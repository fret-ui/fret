use std::{fs, path::Path, sync::OnceLock};

use fret_compiler::{CompileOptions, MemoryPackageFs, PackageFs, compile_package};
use fret_data::runtime::FretBundle;

use super::Result;

pub fn snapshot() -> Result<&'static MemoryPackageFs> {
    static PACKAGE: OnceLock<std::result::Result<MemoryPackageFs, String>> = OnceLock::new();
    PACKAGE
        .get_or_init(|| load().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| error.clone().into())
}

struct AppModule {
    name: &'static str,
    entry: &'static str,
    source: &'static str,
}

impl AppModule {
    fn install(self, package: &mut MemoryPackageFs) {
        let Self {
            name,
            entry,
            source,
        } = self;
        let manifest = format!(
            r#"[package]
name = "{name}"
version = "1.0.0"
role = "app"
entry = "src/{entry}.fret"

[dependencies]
"@fret_ui/app" = {{ path = "../registries/fret-ui-app" }}
"#
        );
        package.insert_text(format!("{name}/fret.toml"), manifest);
        package.insert_text(format!("{name}/src/{entry}.fret"), source);
    }
}

fn load() -> Result<MemoryPackageFs> {
    let mut package = MemoryPackageFs::new();
    AppModule {
        name: "chrome",
        entry: "chrome",
        source: include_str!("chrome.fret"),
    }
    .install(&mut package);
    AppModule {
        name: "planner",
        entry: "relocation",
        source: super::SOURCE,
    }
    .install(&mut package);
    package.insert_text(
        "planner/src/calculator.fret",
        include_str!("calculator.fret"),
    );
    let root = std::env::var_os("FRET_REGISTRIES_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registries"),
        Into::into,
    );
    for name in ["fret-ui-app", "fret-ui-icons"] {
        read_tree(
            &root.join(name),
            &format!("registries/{name}"),
            &mut package,
        )?;
    }
    // Preserve metadata, fonts, locales and lints. Narrow only the public
    // module in this private in-memory snapshot.
    let app_root = "registries/fret-ui-app";
    let manifest = package
        .source_text("registries/fret-ui-app/fret.toml")
        .ok_or("missing App manifest")?;
    let (app, _, diagnostics) = fret_compiler::parse_manifest(&package, app_root, &manifest, None);
    let app = app.ok_or_else(|| format!("App manifest diagnostics: {diagnostics:?}"))?;
    let facade = app.exports().get(".").ok_or("missing App facade")?;
    package.insert_text(
        format!("{app_root}/{facade}"),
        include_str!("app_exports.fret"),
    );
    Ok(package)
}

fn read_tree(directory: &Path, prefix: &str, package: &mut MemoryPackageFs) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".fret-transaction.lock" {
            continue;
        }
        let path = format!("{prefix}/{}", name.to_string_lossy());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            read_tree(&entry.path(), &path, package)?;
        } else if kind.is_file() {
            package.insert_bytes(path, fs::read(entry.path())?);
        }
    }
    Ok(())
}

pub fn chrome() -> Result<FretBundle> {
    let output = compile_package(snapshot()?, "chrome", None, &CompileOptions::default());
    if !output.diagnostics.is_empty() {
        return Err(format!("chrome diagnostics: {:?}", output.diagnostics).into());
    }
    Ok(FretBundle::from_fretb(
        &output.fretb.ok_or("chrome did not compile")?,
        &Default::default(),
    )?)
}
