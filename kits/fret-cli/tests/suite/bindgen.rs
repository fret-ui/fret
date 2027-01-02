use std::{
    ffi::OsString,
    fs::{self, File},
    path::Path,
    process::Command,
    time::{Duration, UNIX_EPOCH},
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/bindgen");

#[test]
fn cli_output_matches_v1_bindgen_with_the_requested_overrides() {
    let source = Path::new(FIXTURES).join("hud.fret");
    let output = Command::new(env!("CARGO_BIN_EXE_fret"))
        .args([
            "bindgen",
            "--module",
            "bindings",
            "--path-type",
            "player.level=crate::Level",
            "--path-type",
            "player.score=::core::primitive::i32",
            "--path-type",
            "hud.zoom=::core::primitive::f32",
            "--action-name",
            "hud.cast=cast_spell",
        ])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let blueprint = fret_data::parse_blueprint(&fs::read_to_string(source).unwrap()).unwrap();
    let expected = fret_bindgen::generate(
        &blueprint,
        &fret_bindgen::Options::default().with(|options| {
            options.module = Some("bindings".into());
            options.path_types = [
                ("player.level".into(), "crate::Level".into()),
                ("player.score".into(), "::core::primitive::i32".into()),
                ("hud.zoom".into(), "::core::primitive::f32".into()),
            ]
            .into();
            options.action_names = [("hud.cast".into(), "cast_spell".into())].into();
        }),
    )
    .unwrap();
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap(),
        expected.code()
    );
}

#[test]
fn cli_bindgen_output_keeps_the_existing_mtime_when_bytes_match() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("nested/bindings.rs");
    let source = directory.path().join("feature.fret");
    let run = |flag| {
        let result = Command::new(env!("CARGO_BIN_EXE_fret"))
            .args(["bindgen", "--entry", "Feature"])
            .arg(&source)
            .arg(flag)
            .arg(&output)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stdout.is_empty());
    };
    let document = "@fret(1)\n\naction save() = \"save\"\nexport component Feature() {\n    row(w: 100px, role: .button, a11y_label: \"Save\") {\n        on press => emit save()\n    }\n}\n";
    fs::write(&source, document).unwrap();
    run("-o");
    let original = fs::read(&output).unwrap();
    let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    File::options()
        .write(true)
        .open(&output)
        .unwrap()
        .set_modified(time)
        .unwrap();
    fs::write(&source, document.replace("w: 100px", "w: 120px")).unwrap();
    run("--output");
    assert_eq!(fs::metadata(&output).unwrap().modified().unwrap(), time);
    assert_eq!(fs::read(&output).unwrap(), original);
    fs::write(&source, document.replace("= \"save\"", "= \"apply\"")).unwrap();
    run("-o");
    assert_ne!(fs::read(&output).unwrap(), original);
    assert_ne!(fs::metadata(&output).unwrap().modified().unwrap(), time);
}

#[test]
fn cli_resolves_declared_package_dependencies_for_the_selected_entry() {
    let fixtures = Path::new(FIXTURES);
    let root = fixtures.join("project");
    let run = |entry: &str| {
        Command::new(env!("CARGO_BIN_EXE_fret"))
            .args(["bindgen", "--root"])
            .arg(&root)
            .args(["src/main.fret", "--entry", entry, "--module", "project_ui"])
            .output()
            .unwrap()
    };

    let output = run("Main");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let code = String::from_utf8(output.stdout).unwrap();
    assert!(code.contains("pub mod project_ui {"));
    for source_name in ["Main", "host.message"] {
        assert!(
            code.contains(&format!("{source_name:?}")),
            "missing {source_name}"
        );
    }
    assert!(!code.contains("\"Other\""), "{code}");
    let unknown = run("Missing");
    assert!(!unknown.status.success());
    assert!(
        String::from_utf8_lossy(&unknown.stderr)
            .contains("unknown exported entry component \"Missing\"")
    );
}

#[test]
fn check_requires_output_and_never_rewrites_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bindings.rs");
    let run = |flags: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fret"));
        cmd.arg("bindgen")
            .arg(Path::new(FIXTURES).join("hud.fret"))
            .args(flags);
        if flags.last() != Some(&"--check") {
            cmd.arg(&path);
        }
        cmd.output().unwrap()
    };
    let missing = run(&["--check"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("requires -o"));
    let drift = || {
        let result = run(&["--check", "--out"]);
        assert!(!result.status.success());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("bindings.rs") && error.contains("without --check"),
            "{error}"
        );
    };
    drift();
    assert!(!path.exists());
    assert!(run(&["-o"]).status.success());
    assert!(run(&["--check", "--output"]).status.success());
    fs::write(&path, "stale").unwrap();
    drift();
    assert_eq!(fs::read(&path).unwrap(), b"stale");
}

#[test]
fn output_flag_rejects_known_cli_flags_and_accepts_flexible_check_ordering() {
    let dir = tempfile::tempdir().unwrap();
    let source = Path::new(FIXTURES).join("hud.fret");
    let path = dir.path().join("bindings.rs");

    for (out_flag, next_flag) in [
        ("-o", "--check"),
        ("--output", "--check"),
        ("--out", "--entry"),
        ("-o", "--root"),
        ("-o", "--help"),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_fret"))
            .current_dir(dir.path())
            .arg("bindgen")
            .arg(&source)
            .args([out_flag, next_flag])
            .output()
            .unwrap();
        assert!(
            !result.status.success(),
            "expected {out_flag} {next_flag} to fail"
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("expected an output path") && stderr.contains(next_flag),
            "{stderr}"
        );
        assert!(
            !dir.path().join(next_flag).exists(),
            "{out_flag} {next_flag} must not write a file named {next_flag}"
        );
    }

    let generated = Command::new(env!("CARGO_BIN_EXE_fret"))
        .arg("bindgen")
        .arg(&source)
        .arg("-o")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );

    // Flag ordering variations with --check before, between, and after -o <path>.
    for args in [
        [
            OsString::from("bindgen"),
            source.as_os_str().to_owned(),
            OsString::from("-o"),
            path.as_os_str().to_owned(),
            OsString::from("--check"),
        ],
        [
            OsString::from("bindgen"),
            OsString::from("--check"),
            OsString::from("-o"),
            path.as_os_str().to_owned(),
            source.as_os_str().to_owned(),
        ],
        [
            OsString::from("bindgen"),
            OsString::from("-o"),
            path.as_os_str().to_owned(),
            source.as_os_str().to_owned(),
            OsString::from("--check"),
        ],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_fret"))
            .args(&args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    // CRLF checkouts also pass `fret bindgen --check`.
    let crlf = fs::read_to_string(&path).unwrap().replace('\n', "\r\n");
    fs::write(&path, crlf).unwrap();
    let crlf_check = Command::new(env!("CARGO_BIN_EXE_fret"))
        .arg("bindgen")
        .arg(&source)
        .arg("-o")
        .arg(&path)
        .arg("--check")
        .output()
        .unwrap();
    assert!(
        crlf_check.status.success(),
        "{}",
        String::from_utf8_lossy(&crlf_check.stderr)
    );
}

#[test]
fn cli_bindgen_supports_multilanguage_targets_and_engine_schema() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("native.fret");
    fs::write(
        &source,
        "@fret(1)\nextern readonly hp: Int = \"hud.hp\"\nexport component Hud() { text(f\"{hp}\") }\n",
    )
    .unwrap();
    let blueprint = fret_data::parse_blueprint(&fs::read_to_string(&source).unwrap()).unwrap();

    for (flag, target) in [
        ("rust", fret_bindgen::TargetLanguage::Rust),
        ("c99", fret_bindgen::TargetLanguage::C99),
        ("cpp20", fret_bindgen::TargetLanguage::Cpp20),
        ("csharp", fret_bindgen::TargetLanguage::CSharp),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fret"))
            .args(["bindgen", "--target", flag])
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "target {flag}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = fret_bindgen::generate(
            &blueprint,
            &fret_bindgen::Options::default().with(|options| {
                options.target = target;
                options.custom_tags = fret_tooling::catalog::ProjectCatalog::default()
                    .tags()
                    .to_vec();
            }),
        )
        .unwrap();
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap(),
            expected.code(),
            "target {flag}"
        );
    }

    let bad_target = Command::new(env!("CARGO_BIN_EXE_fret"))
        .args(["bindgen", "--target", "zig"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(!bad_target.status.success());
    assert!(
        String::from_utf8_lossy(&bad_target.stderr).contains("unsupported bindgen target"),
        "{}",
        String::from_utf8_lossy(&bad_target.stderr)
    );

    let dup_target = Command::new(env!("CARGO_BIN_EXE_fret"))
        .args(["bindgen", "--target", "c99", "--target", "cpp20"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(!dup_target.status.success());
    assert!(
        String::from_utf8_lossy(&dup_target.stderr).contains("duplicate --target"),
        "{}",
        String::from_utf8_lossy(&dup_target.stderr)
    );

    // Valid engine schema manifest round-trip via `--engine-schema <path>`.
    let manifest = blueprint
        .compile(fret_tooling::catalog::ProjectCatalog::default().tags())
        .unwrap()
        .engine_schema_manifest(
            1,
            fret_data::schema::EngineRegistryPins::new(
                "1".repeat(64),
                "2".repeat(64),
                "3".repeat(64),
                "4".repeat(64),
                "5".repeat(64),
            ),
        )
        .unwrap();
    let schema_path = dir.path().join("engine-schema.json");
    fs::write(&schema_path, manifest.try_canonical_json().unwrap()).unwrap();
    let with_schema = Command::new(env!("CARGO_BIN_EXE_fret"))
        .args(["bindgen", "--engine-schema"])
        .arg(&schema_path)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        with_schema.status.success(),
        "{}",
        String::from_utf8_lossy(&with_schema.stderr)
    );
    let digest = manifest.try_digest().unwrap();
    assert!(
        String::from_utf8_lossy(&with_schema.stdout).contains(&digest),
        "generated bindings must embed the pinned engine schema digest"
    );

    // Invalid JSON in `--engine-schema` fails with a clear diagnostic.
    let bad_schema = dir.path().join("bad-schema.json");
    fs::write(&bad_schema, "{not json").unwrap();
    let bad_result = Command::new(env!("CARGO_BIN_EXE_fret"))
        .args(["bindgen", "--engine-schema"])
        .arg(&bad_schema)
        .arg(&source)
        .output()
        .unwrap();
    assert!(!bad_result.status.success());
}
