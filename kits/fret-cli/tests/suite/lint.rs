use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

#[test]
fn discovery_needs_no_manifest_or_source() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| run(dir.path(), args);
    for command in ["lint", "check"] {
        let list = run(&[command, "--list-lints"]);
        assert!(list.status.success());
        assert!(String::from_utf8_lossy(&list.stdout).contains("no_raw_duration"));
        let list = json(&run(&[command, "--list-lints", "--format=json"]));
        for rule in [
            "no_raw_color",
            "no_raw_font_size",
            "no_raw_radius",
            "no_raw_duration",
            "non_square_icon_button",
            "redundant_high_contrast_param",
            "no_raw_interactive_shell",
            "no_hardcoded_builtin_copy",
        ] {
            let rule = list
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["name"] == rule)
                .unwrap();
            assert_eq!(rule["group"], "craft");
            assert_eq!(rule["default_level"], "warn");
        }
        let doc = run(&[command, "--explain", "no-raw-duration"]);
        assert!(doc.status.success());
        let text = String::from_utf8_lossy(&doc.stdout);
        assert!(text.contains("0ms") && text.contains("Good") && text.contains("Bad"));
        let doc = json(&run(&[
            command,
            "--format",
            "json",
            "--explain",
            "no_raw_duration",
        ]));
        for key in [
            "name",
            "group",
            "default_level",
            "rationale",
            "bad",
            "good",
            "fix",
        ] {
            assert!(!doc[key].as_str().unwrap().is_empty());
        }
        let typo = run(&[command, "--explain", "no_raw_duraton"]);
        assert!(!typo.status.success());
        assert!(String::from_utf8_lossy(&typo.stderr).contains("no_raw_duration"));
    }
}

#[test]
fn ordered_flags_control_package_diagnostics_and_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    let manifest = "[package]\nname = 'demo'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/demo.fret'\n[lints]\n";
    fs::write(
        root.join("fret.toml"),
        format!("{manifest}no_raw_duration = {{ level = 'deny', priority = 100 }}\n"),
    )
    .unwrap();
    fs::write(root.join("src/demo.fret"), "@fret(1)\nexport skin Hover { @transition(prop: .bg, duration: 80ms) }\nexport component Card() { row(skin: Hover) }\n").unwrap();
    let check = |flags: &[&str], success| {
        let output = run(
            root,
            &[&["lint", "src/demo.fret", "--format", "json"][..], flags].concat(),
        );
        assert_eq!(output.status.success(), success, "{flags:?} {output:?}");
        json(&output)
    };
    let items = check(&["-W", "no-raw-duration"], true);
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["rule"] == "no_raw_duration"
                && d["group"] == "craft"
                && d["help"] == "fret check --explain no_raw_duration"),
        "{items}"
    );
    check(&["-D", "craft", "-A", "no_raw_duration"], true);
    check(&["--allow", "craft", "--deny", "no-raw-duration"], false);
    let denied = check(&["-Wno_raw_duration", "-D", "warnings"], false);
    assert_eq!(denied, items);
    assert_eq!(
        check(&["--warn", "no-raw-duration", "--deny-warnings"], false),
        items
    );
    check(&["-F", "no_raw_duration", "--allow", "craft"], false);
    check(&["--forbid", "craft", "-W", "no_raw_duration"], false);
    check(&["-D", "warnings", "-W", "no_raw_duration"], true);
    let redundant = check(
        &[
            "-W",
            "useless-lint-override",
            "-D",
            "no-raw-duration",
            "-A",
            "no_raw_duration",
        ],
        true,
    );
    assert!(
        redundant
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["rule"] == "useless_lint_override")
    );
    let typo = check(&["-A", "no_raw_duration", "-W", "no_raw_duraton"], true);
    assert!(
        typo.as_array()
            .unwrap()
            .iter()
            .any(|d| d["rule"] == "unknown_lint")
    );
    fs::write(
        root.join("fret.toml"),
        format!("{manifest}no_raw_duraton = 'deny'\n"),
    )
    .unwrap();
    let denied = check(&["-D", "unknown-lint"], false);
    assert!(
        denied
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["rule"] == "unknown_lint"
                && d["message"].as_str().unwrap().contains("no_raw_duration"))
    );
    check(&["-A", "unknown_lint"], true);
    fs::write(
        root.join("fret.toml"),
        format!("{manifest}craft = 'forbid'\n"),
    )
    .unwrap();
    let conflict = check(&["-A", "no_raw_duration"], false);
    assert!(
        conflict
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains("forbidden"))
    );
}

#[test]
fn standalone_check_and_lint_honor_overrides() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.fret"),
        "@fret(1)\nexport component Main() { row() @transition(prop: .bg, duration: 80ms) }\n",
    )
    .unwrap();
    for command in ["check", "lint"] {
        let output = run(dir.path(), &[command, "main.fret", "--format=json"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(json(&output)[0]["rule"], "no_raw_duration", "{output:?}");
        let output = run(
            dir.path(),
            &[
                command,
                "-D",
                "no-raw-duration",
                "main.fret",
                "--format=json",
            ],
        );
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(json(&output)[0]["rule"], "no_raw_duration", "{output:?}");
        let output = run(
            dir.path(),
            &[
                command,
                "-W",
                "no-raw-duration",
                "main.fret",
                "--format=json",
            ],
        );
        assert!(output.status.success(), "{output:?}");
        assert_eq!(json(&output)[0]["rule"], "no_raw_duration", "{output:?}");
    }
}
