#![cfg(not(target_arch = "wasm32"))]

use std::{fs, path::Path};

fn normalize_checkout(source: &str) -> String {
    source.replace("\r\n", "\n")
}

#[test]
fn multiline_block_comments_format_identically_with_crlf() {
    let lf = "@fret(1)\n\n/* First line.\n * Second line.\n */\n";
    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(
        fret_tooling::format_source(&normalize_checkout(lf)).unwrap(),
        fret_tooling::format_source(&normalize_checkout(&crlf)).unwrap(),
    );
}

#[test]
fn host_modules_use_canonical_fret_source() {
    fn check(path: &Path) {
        if path.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                let child = child.unwrap();
                if !child.file_type().unwrap().is_symlink() {
                    check(&child.path());
                }
            }
        } else if path
            .extension()
            .is_some_and(|extension| extension == "fret")
        {
            let source = normalize_checkout(&fs::read_to_string(path).unwrap());
            let canonical = fret_tooling::format_source(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert_eq!(canonical, source, "fret fmt --check: {}", path.display());
        }
    }

    let host = Path::new(env!("CARGO_MANIFEST_DIR"));
    for path in [
        "src",
        "examples",
        "tests",
        "../../examples/editor.fret",
        "../../examples/phantom_hud.fret",
        "../../examples/settings-starter/ui",
    ] {
        check(&host.join(path));
    }
}
