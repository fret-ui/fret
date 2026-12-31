// Run standalone with fret-compiler to refresh the archive.
#[cfg(test)]
use fret::compiler as fret_compiler;
use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};

fn generate_overlay_bytes() -> Vec<u8> {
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
    output
        .fretpak
        .unwrap_or_else(|| panic!("{:?}", output.diagnostics))
}

#[test]
fn overlay_bytes_are_reproducible() {
    let bytes = generate_overlay_bytes();
    if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fret-host/tests/engine_embedding_contract/fixture/overlay.fretpak");
        std::fs::write(path, &bytes).unwrap();
        return;
    }
    assert_eq!(bytes, include_bytes!("overlay.fretpak"));
}

#[cfg(not(test))]
fn main() {
    std::fs::write(
        std::path::Path::new(file!()).with_file_name("overlay.fretpak"),
        generate_overlay_bytes(),
    )
    .unwrap();
}
