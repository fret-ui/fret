use fret_compiler::{
    CompileOptions, CompileOutput, CompiledLibrary, LintLevel, MemoryPackageFs, PackageFs,
    RecordingPackageFs, Severity, SharedCompiledLibraries, compile_package,
    compile_package_with_libraries, compile_single_source,
    query::{QueryDb, QueryKind},
};
use std::{
    sync::{Arc, Barrier},
    thread,
};

#[test]
fn compiler_inputs_and_results_are_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<CompileOptions>();
    assert_send_sync::<CompileOutput>();
    assert_send_sync::<CompiledLibrary>();
    assert_send_sync::<MemoryPackageFs>();
    assert_send_sync::<QueryDb>();
    assert_send_sync::<SharedCompiledLibraries>();
}

#[test]
fn standalone_compiles_only_valid_modules() {
    let opts = CompileOptions::default();
    let output = compile_single_source(
        "./hud.fret",
        "@fret(1)\nexport component Hud() { row }",
        &opts,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert!(output.fretb.is_some());
    for (path, source) in [
        ("hud.fret", "@fret(1)\nexport component {"),
        ("../hud.fret", "@fret(1)\nexport component Hud() { row }"),
    ] {
        let failed = compile_single_source(path, source, &opts);
        assert!(failed.fretb.is_none());
        assert!(
            failed
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error)
        );
    }
}

#[test]
fn read_set_includes_probes_imports_and_assets() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname='hud'\nversion='1.0.0'\nrole='app'\nentry='src/hud.fret'",
    );
    fs.insert_text(
        "src/hud.fret",
        "@fret(1)\nimport { Mark } from \"./mark.fret\"\nexport component Hud() { Mark() }",
    );
    fs.insert_text(
        "src/mark.fret",
        "@fret(1)\nexport component Mark() { icon(\"icon.svg\") }",
    );
    fs.insert_text("icon.svg", "<svg width=\"8\" height=\"8\"/>");
    fs.insert_text("other.svg", "unused");
    let recorded = RecordingPackageFs::new(&fs as &dyn PackageFs);
    assert!(recorded.read_bytes("./src/../absent").is_none());
    let output = compile_package(&recorded, "", None, &CompileOptions::default());
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    let paths = recorded.into_paths();
    for path in [
        "absent",
        "fret.toml",
        "src/hud.fret",
        "src/mark.fret",
        "icon.svg",
    ] {
        assert!(paths.contains(path), "{paths:?}");
    }
    assert!(!paths.contains("other.svg"));
}

#[test]
fn independent_workers_reuse_checked_libraries_and_match_cold_outputs() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "base/fret.toml",
        "[package]\nname='base'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/base.fret'",
    );
    fs.insert_text(
        "base/src/base.fret",
        "@fret(1)\nexport component Label() { text(\"Ready\") }",
    );
    fs.insert_text("ui/fret.toml", "[package]\nname='ui'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/ui.fret'\n[dependencies]\nbase='*'");
    fs.insert_text(
        "ui/src/ui.fret",
        "@fret(1)\nimport { Label } from \"base\"\nexport component Widget() { Label() }",
    );
    let shared = Arc::new(SharedCompiledLibraries::compile(&fs, &["ui"], None).unwrap());
    let mut leaves = MemoryPackageFs::new();
    let mut cases = Vec::new();
    for i in 0..8 {
        let root = format!("app{i}");
        let manifest = format!(
            "[package]\nname='{root}'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n[dependencies]\nui={{path='../ui'}}"
        );
        let source = r#"@fret(1)
import { Widget } from "ui"
export component Main() {
    row(bg: #fff) @transition(prop: .bg, duration: 80ms) { Widget() }
}"#;
        for files in [&mut fs, &mut leaves] {
            files.insert_text(format!("{root}/fret.toml"), &manifest);
            files.insert_text(format!("{root}/src/main.fret"), source);
        }
        let level = [
            LintLevel::Warn,
            LintLevel::Allow,
            LintLevel::Deny,
            LintLevel::Forbid,
        ][i % 4];
        let color = if i < 4 {
            LintLevel::Allow
        } else {
            LintLevel::Warn
        };
        let opts = CompileOptions::default().with_lint_overrides(vec![
            ("no_raw_duration".into(), level),
            ("no_raw_color".into(), color),
        ]);
        let cold = compile_package(&fs, &root, None, &opts);
        cases.push((root, opts, level, cold));
    }
    let barrier = Barrier::new(cases.len());
    thread::scope(|scope| {
        for (root, opts, level, cold) in &cases {
            let shared = Arc::clone(&shared);
            let (barrier, leaves) = (&barrier, &leaves);
            scope.spawn(move || {
                let mut db = shared.worker();
                barrier.wait();
                let output = db.compile_package_output(leaves, root, None, opts, None, &[], false);
                assert_eq!(output.diagnostics, cold.diagnostics);
                assert_eq!(output.fretb, cold.fretb);
                let severity = output
                    .diagnostics
                    .iter()
                    .find(|d| d.code == "no_raw_duration")
                    .map(|d| d.severity);
                let expected = match level {
                    LintLevel::Warn => Some(Severity::Warning),
                    LintLevel::Allow => None,
                    _ => Some(Severity::Error),
                };
                assert_eq!(severity, expected, "{:?}", output.diagnostics);
                assert_eq!(
                    output.fretb.is_some(),
                    expected != Some(Severity::Error),
                    "{:?}",
                    output.diagnostics
                );
                for kind in [
                    QueryKind::Parse,
                    QueryKind::ModuleSemantics,
                    QueryKind::CompiledLibrary,
                ] {
                    assert_eq!(db.stats(kind).recomputes, 1, "{kind:?}");
                }
                let lib = shared.get("ui").unwrap();
                assert!(Arc::ptr_eq(
                    lib,
                    &db.compiled_library(lib.package_id).unwrap()
                ));
            });
        }
    });
    let (root, opts, _, cold) = &cases[0];
    let linked = compile_package_with_libraries(&leaves, root, None, opts, &shared);
    assert_eq!(linked.fretb, cold.fretb);
    assert_eq!(linked.diagnostics, cold.diagnostics);
}

#[test]
fn recording_preserves_anchors_and_rejected_probes() {
    let fs = MemoryPackageFs::new();
    let recorder = RecordingPackageFs::new(&fs);
    for path in [
        "/",
        "",
        "/app/fret.toml",
        "app/fret.toml",
        r"\app\src\.\main.fret",
        "../missing",
        r"pkg\..\..\bad",
    ] {
        recorder.read_bytes(path);
    }
    assert_eq!(
        recorder.into_paths(),
        [
            "/",
            "",
            "/app/fret.toml",
            "app/fret.toml",
            "/app/src/main.fret",
            "../missing",
            "pkg/../../bad"
        ]
        .map(String::from)
        .into()
    );
}

#[test]
fn invalid_entry_name_reports_the_path_before_source_loading() {
    let out = compile_single_source("a:b.fret", "invalid", &Default::default());
    assert_eq!(out.diagnostics.len(), 1);
    let error = &out.diagnostics[0];
    assert_eq!(error.code, "E604");
    assert_eq!(error.path, "a:b.fret");
    assert!(error.message.contains("invalid entry path"));
}

const DURATION: &str =
    "@fret(1)\nexport component Hud() { row() @transition(prop: .bg, duration: 80ms) }";
const APP: &str = "[package]\nname='member'\nversion='1.0.0'\nrole='app'\nentry='src/hud.fret'\n";

fn lint(name: &str, level: LintLevel) -> CompileOptions {
    CompileOptions::default().with_lint_overrides(vec![(name.into(), level)])
}

#[test]
fn member_flags_do_not_apply_to_the_workspace_root_package() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("ws/fret.toml", "[workspace]\nmembers=['member']\n[package]\nname='root'\nversion='1.0.0'\nrole='library'\n[lints]\nno_raw_duration='forbid'");
    fs.insert_text("ws/member/fret.toml", APP);
    fs.insert_text("ws/member/src/hud.fret", DURATION);
    let allowed = compile_package(
        &fs,
        "ws/member",
        None,
        &lint("no_raw_duration", LintLevel::Allow),
    );
    assert!(
        allowed.fretb.is_some() && allowed.diagnostics.is_empty(),
        "{:?}",
        allowed.diagnostics
    );
    let warn = compile_package(
        &fs,
        "ws/member",
        None,
        &lint("unknown_typo", LintLevel::Warn),
    );
    let paths: Vec<_> = warn
        .diagnostics
        .iter()
        .filter(|d| d.code == "unknown_lint")
        .map(|d| d.path.as_str())
        .collect();
    assert_eq!(paths, ["ws/member/fret.toml"]);
}

#[test]
fn loaded_project_replays_lints_and_invalidates_only_on_changes() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("app/fret.toml", APP);
    fs.insert_text("app/src/hud.fret", DURATION);
    let mut db = QueryDb::new(4096);
    let project = db.load_package_graph(&fs, "app", None).unwrap();
    let default = CompileOptions::default();
    let deny = lint("no_raw_duration", LintLevel::Deny);
    let mut policy = fret_compiler::ResolvedLintConfig::default();
    policy.apply_overrides(&[("no_raw_duration".into(), LintLevel::Allow)], "test");
    let allow = deny.clone().with_standalone_lint_policy(policy);
    let deny_again = allow
        .clone()
        .with_lint_overrides(vec![("no_raw_duration".into(), LintLevel::Deny)]);
    for (opts, recomputes, emits) in [
        (&default, 1, true),
        (&deny, 1, false),
        (&default, 1, true),
        (&allow, 1, true),
        (&deny_again, 1, false),
        (&deny, 0, false),
    ] {
        db.reset_stats();
        let actual = db.compile_loaded_project_output(&project, opts, false);
        let cold = compile_package(&fs, "app", None, opts);
        assert_eq!(actual.diagnostics, cold.diagnostics);
        assert_eq!(actual.fretb, cold.fretb);
        assert_eq!(actual.lints, cold.lints);
        assert_eq!(actual.fretb.is_some(), emits);
        assert_eq!(db.stats(QueryKind::LintPackage).recomputes, recomputes);
    }
}

#[test]
fn changing_loaded_options_restores_authored_and_inherited_meta_lints() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("ws/fret.toml", "[workspace]\nmembers=['app']\n[workspace.lints]\nunknown_workspace_lint='warn'\nno_raw_duration='allow'");
    fs.insert_text("ws/app/src/hud.fret", DURATION);
    for lints in [
        "workspace=true",
        "unknown_local_lint='warn'\nno_raw_duration='allow'",
    ] {
        fs.insert_text("ws/app/fret.toml", format!("{APP}[lints]\n{lints}"));
        let mut db = QueryDb::new(4096);
        let quiet = lint("unknown_lint", LintLevel::Allow);
        let project = db
            .load_package_graph_with_options(&fs, "ws/app", None, &quiet, None, &[])
            .unwrap();
        for opts in [
            CompileOptions::default(),
            lint("unknown_lint", LintLevel::Deny),
            quiet,
        ] {
            let warm = db.compile_loaded_project_output(&project, &opts, false);
            let cold = compile_package(&fs, "ws/app", None, &opts);
            assert_eq!(warm.diagnostics, cold.diagnostics);
            assert_eq!(warm.fretb, cold.fretb);
            assert_eq!(warm.lints, cold.lints);
        }
    }
}
