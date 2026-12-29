use fret_data::runtime::FretBundle;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str], success: bool) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{args:?}: {output:?}");
    output
}

const SOURCE: &str = "@fret(1)\nexport component Hud() { text(\"Ready\") }\n";

#[test]
fn loose_entry_uses_its_directory_for_imports_assets_and_depfile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let ui = root.join("ui");
    fs::create_dir(&ui).unwrap();
    fs::write(
        ui.join("hud.fret"),
        "@fret(1)\nimport { Mark } from \"./mark.fret\"\nexport component Hud() { Mark() }\n",
    )
    .unwrap();
    fs::write(
        ui.join("mark.fret"),
        r#"@fret(1)
const pickup: AssetRef<Cue> = "audio/pickup.wav"
export component Mark() {
    button(cue_asset: pickup, a11y_label: "Pickup") { icon("icon.svg") }
}
"#,
    )
    .unwrap();
    fs::write(ui.join("icon.svg"), "<svg width=\"8\" height=\"8\"/>").unwrap();
    fs::create_dir(ui.join("audio")).unwrap();
    fs::write(ui.join("audio/pickup.wav"), b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0").unwrap();
    fs::write(ui.join("unused.fret"), "invalid").unwrap();
    run(&ui, &["build", "hud.fret", "-o", "hud.fretb"], true);
    let bytes = fs::read(ui.join("hud.fretb")).unwrap();
    FretBundle::from_fretb(&bytes, &Default::default()).unwrap();
    run(
        root,
        &[
            "build",
            "ui/hud.fret",
            "--root",
            ".",
            "-o",
            "my output/hud.fretb",
            "--depfile",
            "hud.d",
        ],
        true,
    );
    assert_eq!(bytes, fs::read(root.join("my output/hud.fretb")).unwrap());
    let deps = fs::read_to_string(root.join("hud.d")).unwrap();
    assert!(deps.starts_with(r"my\ output/hud.fretb:"), "{deps}");
    for name in ["hud.fret", "mark.fret", "icon.svg", "audio/pickup.wav"] {
        assert!(deps.contains(&format!("/ui/{name}")), "{deps}");
    }
    assert!(
        !deps.contains("fret.toml") && !deps.contains("unused"),
        "{deps}"
    );
    assert!(!ui.join("fret.toml").exists());
}

#[test]
fn parallel_batch_matches_serial_and_only_publishes_complete_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["a", "b", "c"] {
        let file = format!("{name}.fret");
        fs::write(root.join(&file), SOURCE.replace("Ready", name)).unwrap();
        run(
            root,
            &["build", &file, "-o", &format!("{name}.fretb")],
            true,
        );
    }
    let batch = [
        "build",
        "c.fret",
        "a.fret",
        "b.fret",
        "--out-dir",
        "out",
        "--jobs",
        "3",
        "--depfile",
        "out/batch.d",
    ];
    run(root, &batch, true);
    let deps = fs::read_to_string(root.join("out/batch.d")).unwrap();
    assert_eq!(deps.lines().count(), 3);
    for (name, line) in ["c", "a", "b"].into_iter().zip(deps.lines()) {
        assert!(
            line.starts_with(&format!("out/{name}.fretb: "))
                && line.ends_with(&format!("/{name}.fret")),
            "{line}"
        );
        let file = format!("{name}.fretb");
        assert_eq!(
            fs::read(root.join(&file)).unwrap(),
            fs::read(root.join("out").join(&file)).unwrap()
        );
    }
    fs::write(root.join("a.fret"), SOURCE).unwrap();
    fs::write(root.join("b.fret"), "@fret(1)\nexport component Broken(").unwrap();
    fs::write(root.join("out/batch.d"), "old dependencies").unwrap();
    run(root, &batch, false);
    assert_eq!(
        fs::read(root.join("out/a.fretb")).unwrap(),
        fs::read(root.join("a.fretb")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(root.join("out/batch.d")).unwrap(),
        "old dependencies"
    );
    fs::write(root.join("c.fret"), "@fret(1)\nexport component Broken(").unwrap();
    let errors = run(root, &batch, false).stderr;
    let text = String::from_utf8_lossy(&errors);
    assert!(
        text.find("c.fret").unwrap() < text.find("b.fret").unwrap(),
        "{text}"
    );
    let mut serial = batch;
    serial[7] = "1";
    assert_eq!(errors, run(root, &serial, false).stderr);
}

#[test]
fn authored_package_and_explicit_dependency_are_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("vendor/src")).unwrap();
    fs::write(root.join("vendor/fret.toml"),"[package]\nname='@game/ui'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/hud.fret'\n").unwrap();
    fs::write(root.join("vendor/src/hud.fret"), SOURCE).unwrap();
    fs::write(
        root.join("menu.fret"),
        "@fret(1)\nimport { Hud } from \"@game/ui\"\nexport component Menu() { Hud() }\n",
    )
    .unwrap();
    let args = [
        "build",
        "menu.fret",
        "--package",
        "@game/ui=vendor",
        "--depfile",
        "menu.d",
    ];
    run(root, &args, true);
    let deps = fs::read_to_string(root.join("menu.d")).unwrap();
    assert!(
        deps.contains("/vendor/fret.toml") && deps.contains("/vendor/src/hud.fret"),
        "{deps}"
    );
    fs::write(root.join("fret.toml"),"[package]\nname='menu'\nversion='1.0.0'\nrole='app'\nentry='menu.fret'\n[dependencies]\n'@game/ui'='*'\n").unwrap();
    fs::write(root.join("other.fret"), SOURCE).unwrap();
    run(root, &args, true);
    assert_eq!(
        fs::read_to_string(root.join("menu.d"))
            .unwrap()
            .matches("fret.toml")
            .count(),
        2
    );
    run(
        root,
        &["build", "other.fret", "--package", "@game/ui=vendor"],
        false,
    );
    run(
        root,
        &[
            "build",
            ".",
            "--package",
            "@game/ui=vendor",
            "--out-dir",
            "out",
        ],
        true,
    );
}

#[test]
fn invalid_batch_arguments_or_destinations_leave_no_partial_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.fret"), SOURCE).unwrap();
    for flags in [
        &["--jobs", "0"][..],
        &["a.fret"],
        &["a.fret", "--out-dir", "out"],
        &["-o", "ui.fretb", "--out-dir", "out"],
        &["--out-dir", "out", "--depfile", "out/a.fretb"],
    ] {
        run(root, &[&["build", "a.fret"][..], flags].concat(), false);
        assert!(!root.join("ui.fretb").exists());
        assert!(!root.join("out/a.fretb").exists());
    }
}

#[test]
fn loose_entries_support_builtin_packages_and_explicit_control_catalogs() {
    use fret_data::{patch::CustomTagSpec, schema::PartSpec};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("hud.fret"),"@fret(1)\nimport { Button } from \"@fret_ui/app/core\"\nexport component Hud() { Button(label: \"Ready\") }\n").unwrap();
    run(root, &["build", "hud.fret", "--builtin"], true);
    run(
        root,
        &["check", "hud.fret", "--builtin", "-D", "no_raw_duration"],
        true,
    );
    fs::write(
        root.join("knob.fret"),
        include_str!("fixtures/custom_control/main.fret"),
    )
    .unwrap();
    const TAG: CustomTagSpec =
        CustomTagSpec::new("knob", &[]).with_parts(&[PartSpec::required("dial")]);
    let descriptor = TAG
        .try_descriptor("studio-host", 1, "studio-host.knob")
        .unwrap();
    fs::write(
        root.join("controls.json"),
        descriptor.try_canonical_json().unwrap(),
    )
    .unwrap();
    run(
        root,
        &[
            "build",
            "knob.fret",
            "--catalog",
            "controls.json",
            "--depfile",
            "ui.d",
        ],
        true,
    );
    assert!(
        fs::read_to_string(root.join("ui.d"))
            .unwrap()
            .contains("controls.json")
    );
}

#[test]
fn loose_lints_are_reported_once_at_the_authored_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("hud.fret"),
        "@fret(1)\nexport component Hud() { row() @transition(prop: .bg, duration: 80ms) }\n",
    )
    .unwrap();
    for (flag, severity) in [
        ("-W", "warning"),
        ("-D", "error"),
        ("-F", "error"),
        ("-A", ""),
    ] {
        let result = run(
            root,
            &[
                "check",
                "hud.fret",
                flag,
                "no_raw_duration",
                "--format=json",
            ],
            severity != "error",
        );
        let diagnostics: Vec<serde_json::Value> = serde_json::from_slice(&result.stdout).unwrap();
        if severity.is_empty() {
            assert!(diagnostics.is_empty());
            continue;
        }
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0]["uri"], "hud.fret");
        assert_eq!(diagnostics[0]["severity"], severity);
    }
}

#[test]
fn output_and_external_depfile_normalize_missing_parents() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("hud.fret"), SOURCE).unwrap();
    // A common-ancestor transaction would try to acquire this invalid lock.
    fs::create_dir(root.join(".fret-transaction.lock")).unwrap();
    let args = [
        "build",
        "hud.fret",
        "-o",
        "a/../out/hud.fretb",
        "--depfile",
        "cache/missing/../deps/hud.d",
    ];
    run(root, &args, true);
    assert!(!root.join("a").exists() && !root.join("cache/missing").exists());
    let bytes = fs::read(root.join("out/hud.fretb")).unwrap();
    let rules = fs::read_to_string(root.join("cache/deps/hud.d")).unwrap();
    assert!(
        rules.starts_with("out/hud.fretb: ") && rules.trim_end().ends_with("/hud.fret"),
        "{rules}"
    );
    fs::write(root.join("hud.fret"), "broken").unwrap();
    run(root, &args, false);
    assert_eq!(bytes, fs::read(root.join("out/hud.fretb")).unwrap());
    assert_eq!(
        rules,
        fs::read_to_string(root.join("cache/deps/hud.d")).unwrap()
    );
}

#[test]
fn output_collisions_precede_source_loading() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (other, dep) in [
        ("b/hud.fret", "deps.d"),
        ("menu.fret", "x/../out/hud.fretb"),
        #[cfg(any(windows, target_os = "macos"))]
        ("b/HUD.fret", "deps.d"),
        #[cfg(any(windows, target_os = "macos"))]
        ("menu.fret", "OUT/HUD.FRETB"),
    ] {
        let output = run(
            root,
            &[
                "build",
                "a/hud.fret",
                other,
                "--jobs",
                "2",
                "--out-dir",
                "out",
                "--depfile",
                dep,
            ],
            false,
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("duplicate output path") && !stderr.contains("a/hud.fret"),
            "{stderr}"
        );
        assert!(!root.join("out").exists());
    }
}

#[cfg(windows)]
#[test]
fn absolute_depfile_paths_preserve_drive_prefixes_and_escape_make_characters() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source_dir = root.join("input $#");
    fs::create_dir(&source_dir).unwrap();
    let input = source_dir.join("hud.fret");
    let target = root.join("out $#/ui.fretb");
    fs::write(&input, SOURCE).unwrap();
    run(
        root,
        &[
            "build",
            input.to_str().unwrap(),
            "-o",
            target.to_str().unwrap(),
            "--depfile",
            "hud.d",
        ],
        true,
    );
    let rule = fs::read_to_string(root.join("hud.d")).unwrap();
    let (target, source) = rule.trim_end().split_once(": ").unwrap();
    for path in [target, source] {
        assert!(
            path.as_bytes()[0].is_ascii_alphabetic() && path[1..].starts_with(":/"),
            "{path}"
        );
        assert!(!path.contains(r"\:") && path.contains(r"\ $$\#"), "{path}");
    }
}

#[test]
fn loose_discovery_respects_explicit_root_and_workspace_only_manifests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("ui")).unwrap();
    fs::write(root.join("ui/hud.fret"), SOURCE).unwrap();
    fs::write(root.join("fret.toml"), "[package]\nname='outer'\nrole='app'\nversion='1.0.0'\nentry='other.fret'\n[controls]\ncatalog='missing.json'").unwrap();
    run(root, &["build", "hud.fret", "--root", "ui"], true);
    fs::write(root.join("fret.toml"), "[workspace]\nmembers=[]").unwrap();
    run(root, &["build", "ui/hud.fret", "--depfile", "hud.d"], true);
    assert!(
        !fs::read_to_string(root.join("hud.d"))
            .unwrap()
            .contains("fret.toml")
    );
}

#[test]
fn manifestless_package_targets_honor_each_lint_level() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("vendor/ui")).unwrap();
    fs::write(
        root.join("vendor/ui/hud.fret"),
        "@fret(1)\nexport component Hud() { row() @transition(prop: .bg, duration: 80ms) }",
    )
    .unwrap();
    for (flag, severity) in [
        ("-D", "error"),
        ("-W", "warning"),
        ("-A", ""),
        ("-F", "error"),
    ] {
        let result = run(
            root,
            &[
                "check",
                "@game/ui/ui/hud.fret",
                "--package",
                "@game/ui=vendor",
                flag,
                "no_raw_duration",
                "--format=json",
            ],
            severity != "error",
        );
        let items: Vec<serde_json::Value> = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(items.len(), usize::from(!severity.is_empty()), "{items:?}");
        if let Some(item) = items.first() {
            assert_eq!(item["uri"], "@game/ui/ui/hud.fret");
            assert_eq!(item["severity"], severity);
            assert_eq!(item["rule"], "no_raw_duration");
        }
    }
}

#[test]
fn lint_options_never_change_the_import_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("project/ui")).unwrap();
    for path in ["project/mark.fret", "mark.fret"] {
        fs::write(root.join(path), SOURCE).unwrap();
    }
    for (import, allowed) in [("../mark.fret", true), ("../../mark.fret", false)] {
        fs::write(
            root.join("project/ui/menu.fret"),
            format!(
                "@fret(1)\nimport {{ Hud }} from \"{import}\"\nexport component Menu() {{ Hud() }}"
            ),
        )
        .unwrap();
        let args = [
            "check",
            "ui/menu.fret",
            "--root",
            "project",
            "--format=json",
        ];
        let plain = run(root, &args, allowed);
        let flagged = run(
            root,
            &[&args[..], &["-D", "no_raw_duration"]].concat(),
            allowed,
        );
        assert_eq!(plain.stdout, flagged.stdout);
    }
}

#[test]
fn loose_import_errors_and_suggestions_use_authored_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("parts")).unwrap();
    for package in ["@missing/widgets", "Invalid"] {
        fs::write(
            root.join("menu.fret"),
            format!(
                "@fret(1)\nimport {{ Hud }} from \"{package}\"\nexport component Menu() {{ Hud() }}"
            ),
        )
        .unwrap();
        let build = run(root, &["build", "menu.fret", "--builtin"], false);
        let message = String::from_utf8_lossy(&build.stderr);
        assert!(
            message.contains("menu.fret") && !message.contains("fret.toml"),
            "{message}"
        );
        let out = run(
            root,
            &["check", "menu.fret", "--builtin", "--format=json"],
            false,
        );
        let items: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
        assert!(items.iter().all(|d| d["uri"] == "menu.fret"), "{items:?}");
        assert!(
            items.iter().any(
                |d| d["span"]["start"] == 9 && d["message"].as_str().unwrap().contains(package)
            ),
            "{items:?}"
        );
    }
    fs::write(
        root.join("menu.fret"),
        "@fret(1)\nexport component Menu() { Hud() }",
    )
    .unwrap();
    for path in ["hud.fret", "parts/hud.fret"] {
        fs::write(root.join(path), SOURCE).unwrap();
        let out = run(root, &["build", "menu.fret"], false);
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(message.contains(&format!("./{path}")), "{message}");
        fs::remove_file(root.join(path)).unwrap();
    }
}
