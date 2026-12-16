//! Run this standalone fixture generator with fret-compiler to refresh the archive.
#![forbid(unsafe_code)]
use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};

fn main() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n");
    fs.insert_text("host/fret.toml", include_str!("host.toml"));
    fs.insert_text("host/src/main.fret", include_str!("host.fret"));
    fs.insert_text("patch/fret.toml", "[package]\nname = 'overlay'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'hud'\ntarget_version = '>=1.0, <2.0'\n");
    fs.insert_text(
        "patch/src/main.fret",
        "@fret(1)\n@mod override Main { part card { opacity: 0.5 } }",
    );
    let output = compile_package(
        &fs,
        "patch",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let archive = output
        .fretpak
        .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
    std::fs::write(
        std::path::Path::new(file!()).with_file_name("overlay.fretpak"),
        archive,
    )
    .unwrap();
}
