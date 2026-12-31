use std::sync::Arc;

use fret_data::{
    patch::{CompiledBundleOptions, CompiledModule},
    runtime::FretBundle,
};

mod anchored_placement;
mod computed;
mod entry_parameters;
mod frame;
mod host_abi;
#[cfg(feature = "source")]
mod localization;
mod mount;
mod mount_limits;
mod publication;
mod reconciliation;
mod reload;
#[cfg(feature = "hot-reload")]
mod route_survivors;
mod row_pool;
mod submit;
mod window;

fn module(bytes: &[u8], options: CompiledBundleOptions) -> Arc<CompiledModule> {
    let bundle = FretBundle::from_fretb(bytes, &Default::default()).unwrap();
    CompiledModule::from_verified_bundle_with_options(bundle, &[], options).unwrap()
}

#[cfg(feature = "source")]
fn compile_fixture(source: &str) -> fret_compiler::CompileOutput {
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'app'\nversion = '0.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("src/main.fret", source.replace("\r\n", "\n"));
    fret_compiler::compile_package(&fs, "", None, &Default::default())
}

#[cfg(feature = "source")]
#[test]
fn cooked_regression_fixtures_match_the_compiler() {
    let rows = include_str!("fixtures/row_pool.fret").replace("\r\n", "\n");
    let gpu = include_str!("fixtures/gpu.fret");
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/binary/fixtures");
    for (name, file, source, bytes) in [
        (
            "reconciliation",
            "reconciliation.fretb",
            include_str!("fixtures/reconciliation.fret").to_owned(),
            include_bytes!("fixtures/reconciliation.fretb").as_slice(),
        ),
        (
            "rows",
            "row_pool.fretb",
            rows.clone(),
            include_bytes!("fixtures/row_pool.fretb").as_slice(),
        ),
        (
            "row paint",
            "row_pool_paint.fretb",
            rows.replace("opacity: 0.5", "opacity: 0.25"),
            include_bytes!("fixtures/row_pool_paint.fretb").as_slice(),
        ),
        (
            "row structure",
            "row_pool_structure.fretb",
            rows.replace(
                "    text(title, opacity: 0.5)",
                "    button\n    text(title, opacity: 0.75)",
            ),
            include_bytes!("fixtures/row_pool_structure.fretb").as_slice(),
        ),
        (
            "GPU quotas",
            "gpu.fretb",
            gpu.to_owned(),
            include_bytes!("fixtures/gpu.fretb").as_slice(),
        ),
        (
            "GPU release",
            "gpu_without_blur.fretb",
            gpu.replace("(backdrop_blur: 6px)", ""),
            include_bytes!("fixtures/gpu_without_blur.fretb").as_slice(),
        ),
        (
            "submit",
            "submit.fretb",
            include_str!("fixtures/submit.fret").to_owned(),
            include_bytes!("fixtures/submit.fretb").as_slice(),
        ),
        (
            "journal",
            "journal.fretb",
            include_str!("fixtures/journal.fret").to_owned(),
            include_bytes!("fixtures/journal.fretb").as_slice(),
        ),
        (
            "computed",
            "computed.fretb",
            include_str!("fixtures/computed.fret").to_owned(),
            include_bytes!("fixtures/computed.fretb").as_slice(),
        ),
        (
            "window",
            "window.fretb",
            include_str!("fixtures/window.fret").to_owned(),
            include_bytes!("fixtures/window.fretb").as_slice(),
        ),
        (
            "anchored placement",
            "anchored_placement.fretb",
            include_str!("fixtures/anchored_placement.fret").to_owned(),
            include_bytes!("fixtures/anchored_placement.fretb").as_slice(),
        ),
    ] {
        let output = compile_fixture(&source);
        if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
            std::fs::write(fixtures.join(file), output.fretb.as_deref().unwrap()).unwrap();
            continue;
        }
        assert!(
            output.fretb.as_deref() == Some(bytes),
            "{name}: {:?}",
            output.diagnostics
        );
    }
}
