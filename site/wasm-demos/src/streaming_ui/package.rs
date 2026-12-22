#![deny(unsafe_code)]

use super::{FretBundle, Result, SOURCE};
use fret_compiler::{MemoryPackageFs, compile_package};
use std::sync::OnceLock;

static PACKAGE: OnceLock<MemoryPackageFs> = OnceLock::new();

pub fn init(inter: &[u8]) {
    PACKAGE.get_or_init(|| {
        let mut fs = MemoryPackageFs::new();
        let registry: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/registry.rs"));
        for &(path, bytes) in registry {
            fs.insert_bytes(path, bytes.to_vec());
        }
        fs.insert_bytes(
            "registries/fret-ui-app/fonts/InterVariable.ttf",
            inter.to_vec(),
        );
        fs.insert_text(
            "registries/fret-ui-app/src/index.fret",
            include_str!("../../../../crates/fret-host/examples/streaming_ui/app_exports.fret"),
        );
        for (name, entry, source) in [
            (
                "chrome",
                "chrome",
                include_str!(concat!(env!("OUT_DIR"), "/chrome.fret")),
            ),
            ("planner", "relocation", SOURCE),
        ] {
            fs.insert_text(
                format!("{name}/fret.toml"),
                format!(
                    r#"[package]
name = "{name}"
version = "1.0.0"
role = "app"
entry = "src/{entry}.fret"
[dependencies]
"@fret_ui/app" = {{ path = "../registries/fret-ui-app" }}
"#
                ),
            );
            fs.insert_text(format!("{name}/src/{entry}.fret"), source);
        }
        fs.insert_text(
            "planner/src/calculator.fret",
            include_str!("../../../../crates/fret-host/examples/streaming_ui/calculator.fret"),
        );
        fs
    });
}

pub fn snapshot() -> Result<&'static MemoryPackageFs> {
    PACKAGE.get().ok_or_else(|| "Missing planner assets".into())
}

pub fn chrome() -> Result<FretBundle> {
    let output = compile_package(snapshot()?, "chrome", None, &Default::default());
    let bytes = output
        .fretb
        .ok_or_else(|| format!("Chrome diagnostics: {:?}", output.diagnostics))?;
    Ok(FretBundle::from_fretb(&bytes, &Default::default())?)
}
