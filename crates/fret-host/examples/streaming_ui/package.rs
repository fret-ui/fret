use std::{fs, path::Path, sync::OnceLock};

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_data::runtime::FretBundle;

use super::Result;

pub fn snapshot() -> Result<&'static MemoryPackageFs> {
    static PACKAGE: OnceLock<std::result::Result<MemoryPackageFs, String>> = OnceLock::new();
    PACKAGE
        .get_or_init(|| load().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| error.clone().into())
}

fn load() -> Result<MemoryPackageFs> {
    let mut package = MemoryPackageFs::new();
    for (name, entry) in [("chrome", "chrome"), ("planner", "relocation")] {
        package.insert_text(
            format!("{name}/fret.toml"),
            format!("[package]\nname = '{name}'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/{entry}.fret'\n[dependencies]\n'@fret_ui/app' = {{ path = '../registries/fret-ui-app' }}\n"),
        );
    }
    package.insert_text("chrome/src/chrome.fret", include_str!("chrome.fret"));
    package.insert_text("planner/src/relocation.fret", super::SOURCE);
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
    let app_root = "registries/fret-ui-app";
    let manifest = fs::read_to_string(root.join("fret-ui-app/fret.toml"))?.replace("\r\n", "\n");
    let (before, exports) = manifest
        .split_once("\n[exports]\n")
        .ok_or("missing App exports")?;
    let (_, after) = exports
        .split_once("\n[")
        .ok_or("missing App manifest sections")?;
    package.insert_text(
        format!("{app_root}/fret.toml"),
        format!("{before}\n[exports]\n\".\" = 'src/planner.fret'\n\n[{after}"),
    );
    package.insert_text(
        format!("{app_root}/src/planner.fret"),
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
