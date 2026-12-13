use std::{fs, io, path::Path};

use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};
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
        output.diagnostics.is_empty(),
        "{root} compilation diagnostics:\n{:#?}",
        output.diagnostics
    );
    output
}

// External documentation fixtures also exercise the warning path, while the
// official registry packages must pass compile_clean without any diagnostics.
pub(super) fn check_fixture_warnings(
    output: &CompileOutput,
    source: &str,
    expected: &[(&str, &str)],
) -> Result<(), String> {
    if output.diagnostics.len() == expected.len()
        && output
            .diagnostics
            .iter()
            .zip(expected)
            .all(|(diagnostic, (code, anchor))| {
                diagnostic.severity == Severity::Warning
                    && diagnostic.code == *code
                    && diagnostic
                        .span
                        .and_then(|(start, end)| source.get(start as usize..end as usize))
                        .is_some_and(|snippet| snippet.contains(anchor))
            })
    {
        return Ok(());
    }
    Err(format!(
        "expected warnings {expected:?}, got {:#?}",
        output.diagnostics
    ))
}

pub(super) fn take_record<'a>(remaining: &mut &'a [u8], len: usize) -> SafeBytes<'a> {
    let (record, rest) = remaining.split_at(len);
    *remaining = rest;
    SafeBytes(record)
}
