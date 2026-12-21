use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"@fret(1)

import { NumberField } from "@fret_ui/app/core"
import { TreeOutlinerRow } from "@fret_ui/studio"

export component Main() {
    col() {
        NumberField(label: t("zoom-level"))
        TreeOutlinerRow(item: { id: 1u64, label: t("scene-root") })
    }
}
"#;

const CATALOG: &str = r#"
zoom-level = Zoom level
scene-root = Scene root
"#;

#[test]
fn checks_localized_components_through_disk_and_builtin_official_exports() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    let source = dir.path().join("src/official.fret");
    let catalog = dir.path().join("en.ftl");
    fs::write(&source, SOURCE).unwrap();
    fs::write(&catalog, CATALOG).unwrap();

    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let disk = [
        "--package",
        "@fret_ui/app=registries/fret-ui-app",
        "--package",
        "@fret_ui/studio=registries/fret-ui-studio",
        "--package",
        "@fret_ui/icons=registries/fret-ui-icons",
    ];
    for packages in [&disk[..], &["--builtin"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_fret"))
            .current_dir(&repo)
            .arg("l10n")
            .arg(&source)
            .arg(&catalog)
            .args(packages)
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{packages:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fs::write(&catalog, "zoom-level = Zoom level\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(&repo)
        .arg("l10n")
        .arg(&source)
        .arg(&catalog)
        .arg("--builtin")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let diagnostics = String::from_utf8(output.stderr).unwrap();
    assert!(
        diagnostics.contains("official.fret:9:50: missing key `scene-root`"),
        "{diagnostics}"
    );
}

#[test]
fn extracts_deterministic_package_domains_defaults_and_round_trip_fluent() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("fret.toml"), "[package]\nname = '@sample/app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[i18n]\ncanonical = 'en.ftl'\n").unwrap();
    fs::write(
        dir.path().join("src/main.fret"),
        SOURCE.replace("t(\"zoom-level\")", "t(\"zoom-level\", args: { level: 2 })"),
    )
    .unwrap();
    fs::write(
        dir.path().join("en.ftl"),
        "zoom-level = Zoom { $level }\nscene-root = Scene root\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_fret"))
            .current_dir(dir.path())
            .arg("l10n")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        output.stdout
    };
    let json = run(&["extract", "src/main.fret", "--builtin"]);
    assert_eq!(
        json,
        run(&["extract", "src/main.fret", "--format", "json", "--builtin"])
    );
    let messages: Vec<serde_json::Value> = serde_json::from_slice(&json).unwrap();
    let app = messages
        .iter()
        .find(|message| message["key"] == "zoom-level")
        .unwrap();
    assert_eq!(app["domain"], "@sample/app");
    assert_eq!(app["args"], serde_json::json!(["level"]));
    assert_eq!(app["default"], "Zoom { $level }");
    assert!(
        app["locations"][0]
            .as_str()
            .unwrap()
            .ends_with("src/main.fret:8:28")
    );
    let close = messages
        .iter()
        .find(|message| message["key"] == "fret-ui-app-close")
        .unwrap();
    assert_eq!(close["domain"], "@fret_ui/app");
    assert_eq!(close["default"], "Close");
    let numbered = messages
        .iter()
        .find(|message| message["key"] == "fret-ui-app-number-field-decrease")
        .unwrap();
    assert_eq!(numbered["args"], serde_json::json!(["label"]));
    assert!(
        numbered["default"]
            .as_str()
            .unwrap()
            .contains("Decrease value")
    );
    assert!(
        messages
            .iter()
            .any(|message| message["domain"] == "@fret_ui/studio")
    );
    let root = run(&["extract", "src/main.fret", "--no-deps", "--builtin"]);
    let root: Vec<serde_json::Value> = serde_json::from_slice(&root).unwrap();
    assert_eq!(root.len(), 2);
    assert!(
        root.iter()
            .all(|message| message["domain"] == "@sample/app")
    );
    for extra in [&[][..], &["--no-deps"][..]] {
        let mut args = vec!["extract", "src/main.fret", "--format", "ftl", "--builtin"];
        args.extend(extra);
        let ftl = run(&args);
        assert_eq!(ftl, run(&args));
        let text = std::str::from_utf8(&ftl).unwrap();
        assert!(text.contains("# domain: @sample/app"));
        assert_eq!(text.contains("# domain: @fret_ui/app"), extra.is_empty());
        fluent_syntax::parser::parse(text).unwrap();
        fs::write(dir.path().join("extracted.ftl"), ftl).unwrap();
        run(&["src/main.fret", "extracted.ftl", "--builtin"]);
    }
    let output = run(&[
        "extract",
        "src/main.fret",
        "--no-deps",
        "--builtin",
        "--out",
        "messages.json",
    ]);
    assert!(output.is_empty());
    assert_eq!(
        fs::read(dir.path().join("messages.json")).unwrap(),
        run(&["extract", "src/main.fret", "--no-deps", "--builtin"])
    );
}

#[test]
fn extracts_manifestless_attributes_and_inline_slots() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.fret"), "@fret(1)\nexport component Main() { rich_text(t(\"dialog.title\", args: { user: \"Ada\" }, inline: { key: span(\"A\") })) }\n").unwrap();
    for format in ["json", "ftl"] {
        let output = Command::new(env!("CARGO_BIN_EXE_fret"))
            .current_dir(dir.path())
            .args(["l10n", "extract", "main.fret", "--format", format])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if format == "json" {
            let messages: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(messages[0]["key"], "dialog");
            assert_eq!(messages[0]["attr"], "title");
            assert!(messages[0]["domain"].is_null());
            assert_eq!(messages[0]["inline"], serde_json::json!(["key"]));
        } else {
            let text = String::from_utf8(output.stdout).unwrap();
            fluent_syntax::parser::parse(text.as_str()).unwrap();
            fs::write(dir.path().join("extracted.ftl"), text).unwrap();
            let checked = Command::new(env!("CARGO_BIN_EXE_fret"))
                .current_dir(dir.path())
                .args(["l10n", "main.fret", "extracted.ftl"])
                .output()
                .unwrap();
            assert!(
                checked.status.success(),
                "{}",
                String::from_utf8_lossy(&checked.stderr)
            );
        }
    }
}
