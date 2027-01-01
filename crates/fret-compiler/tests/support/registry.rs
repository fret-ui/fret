use std::{fs, io, path::Path};

use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, PackageFs, compile_package};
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
    if matches!(
        root,
        "registries/fret-ui-studio" | "registry_studio" | "registries/stories" | "stories_app"
    ) {
        // Both Studio fallback lists come from callers. Pin the two exact scan
        // sites in every linked fixture and reject any other diagnostic.
        let mut actual = Vec::new();
        for diagnostic in &output.diagnostics {
            assert_eq!(diagnostic.code, "unbounded_list_lookup", "{diagnostic:?}");
            assert_eq!(diagnostic.severity, fret_compiler::Severity::Warning);
            let (start, end) = diagnostic.span.unwrap();
            let source = package_fs.read_utf8(&diagnostic.path).unwrap();
            let call = source[start as usize..end as usize]
                .split_whitespace()
                .collect::<String>();
            actual.push((diagnostic.path.as_str(), call));
        }
        actual.sort();
        assert_eq!(
            actual,
            [
                (
                    "registries/fret-ui-studio/src/components/compound/command_palette.fret",
                    "find_key(sequences,.id,command.id,)".into()
                ),
                (
                    "registries/fret-ui-studio/src/components/compound/log_console.fret",
                    "find_key(rows,.id,key)".into()
                ),
            ]
        );
    } else {
        assert!(
            output.diagnostics.is_empty(),
            "{root} compilation diagnostics:\n{:#?}",
            output.diagnostics
        );
    }
    output
}

pub(super) fn take_record<'a>(remaining: &mut &'a [u8], len: usize) -> SafeBytes<'a> {
    let (record, rest) = remaining.split_at(len);
    *remaining = rest;
    SafeBytes::new(record)
}
