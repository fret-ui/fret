#![forbid(unsafe_code)]

mod add;
mod ai_workflows;
mod authoring;
mod bindgen;
mod check;
mod composed_skin;
mod diagnostic_fixes;
mod dtcg;
mod icons;
mod init;
mod l10n;
mod official_l10n;
mod patch_mcp;
mod preview_metrics;
// The CLI test target already links the compiler adapter, bindgen, and BaseRuntime.
mod api_check;
#[path = "../../../fret-bindgen/tests/suite/readme.rs"]
pub mod readme_quick_taste;
mod semver_check;
mod settings_starter;
mod source_commands;
mod theme_skin;
mod tokens;
mod upgrade;

#[test]
fn top_level_version_flags_print_the_package_version() {
    for flag in ["--version", "-V"] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_fret"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success(), "{flag}: {output:?}");
        assert!(output.stderr.is_empty(), "{flag}: {output:?}");
        assert_eq!(
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [concat!("fret ", env!("CARGO_PKG_VERSION"))],
        );
    }
}
