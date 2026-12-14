use std::{path::Path, sync::OnceLock};

use fret_data::asset::AssetUri;
use fret_tooling::project::{EmbeddedPackages, ProjectCompilation};
use fret_ui_assets::BuiltinAssetProvider;

use crate::CliResult;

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

pub(super) fn compile(
    uri: &AssetUri,
    overlay: impl Fn(&AssetUri) -> Option<Vec<u8>>,
    budget: Option<&std::cell::RefCell<fret_tooling::sandbox::SourceBudget>>,
) -> CliResult<Option<ProjectCompilation>> {
    let parent = Path::new("registry");
    Ok(packages(parent)?.compile_entry_with_source_budget(uri, overlay, budget)?)
}
