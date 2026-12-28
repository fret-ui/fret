use std::{path::Path, sync::OnceLock};

use fret_tooling::project::EmbeddedPackages;
use fret_ui_assets::BuiltinAssetProvider;

pub(crate) fn packages(parent: &Path) -> Result<EmbeddedPackages, String> {
    static BUILTIN: OnceLock<Result<EmbeddedPackages, String>> = OnceLock::new();
    BUILTIN
        .get_or_init(load_packages)
        .as_ref()
        .map(|packages| packages.at(parent))
        .map_err(Clone::clone)
}

fn load_packages() -> Result<EmbeddedPackages, String> {
    let mut provider = BuiltinAssetProvider::new();
    let paths = provider
        .manifest()
        .packages
        .iter()
        .flat_map(|package| package.assets.iter().map(|asset| asset.uri.as_str()));
    EmbeddedPackages::new(Path::new(""), &mut provider, paths)
}
