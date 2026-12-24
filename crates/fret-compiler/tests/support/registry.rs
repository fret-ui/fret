use std::{fs, io, path::Path};

use fret_compiler::{
    CompileOptions, CompileOutput, CompilerDiagnostic, MemoryPackageFs, Severity, compile_package,
};
use fret_loader::SafeBytes;

pub(super) fn repo_root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

pub(super) fn read_source(path: impl AsRef<Path>) -> io::Result<String> {
    fs::read_to_string(path).map(|source| source.replace("\r\n", "\n"))
}

pub(super) fn compile_clean(package_fs: &MemoryPackageFs, root: &str) -> CompileOutput {
    compile_clean_with_options(package_fs, root, &CompileOptions::default())
}

pub(super) fn compile_clean_with_options(
    package_fs: &MemoryPackageFs,
    root: &str,
    options: &CompileOptions,
) -> CompileOutput {
    let output = compile_package(package_fs, root, None, options);
    assert!(
        output
            .diagnostics
            .iter()
            .all(expected_studio_shadow_warning),
        "{root} compilation diagnostics:\n{:#?}",
        output.diagnostics
    );
    output
}

// Plan 70 Tier 3C migrates these existing Studio fallback states.
pub(super) fn expected_studio_shadow_warning(diagnostic: &CompilerDiagnostic) -> bool {
    if diagnostic.code != "W_REDUNDANT_INOUT_SHADOW_STATE"
        || diagnostic.severity != Severity::Warning
    {
        return false;
    }
    let path = diagnostic.path.replace('\\', "/");
    let Some(component) = path.strip_prefix("registries/fret-ui-studio/src/components/") else {
        return false;
    };
    let states: &[&str] = match component {
        "asset_picker_popover.fret" => &["local_open"],
        "command_palette.fret" => &["local_query"],
        "devtools.fret" => &["local_view", "local_event_filter"],
        "dock_tab_bar.fret" => &["local_active"],
        "log_console.fret" => &["local_open", "local_selected"],
        _ => return false,
    };
    states
        .iter()
        .any(|state| diagnostic.message.starts_with(&format!("state '{state}' ")))
}

pub(super) fn take_record<'a>(remaining: &mut &'a [u8], len: usize) -> SafeBytes<'a> {
    let (record, rest) = remaining.split_at(len);
    *remaining = rest;
    SafeBytes(record)
}
