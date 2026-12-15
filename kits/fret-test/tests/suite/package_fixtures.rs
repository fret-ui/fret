use std::{path::Path, sync::OnceLock};

use fret_data::UiBlueprint;
use fret_test::test_support::package_fixture;
use fret_tooling::project::EmbeddedPackages;
use fret_ui_assets::BuiltinAssetProvider;

pub use package_fixture::{part, parts};

pub const APP_MANIFEST: &str = r#"
[package]
name = "fixture"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registry/@fret_ui/app" }
"@fret_ui/game" = { path = "../registry/@fret_ui/game" }
"@fret_ui/hud_recipes" = { path = "../registry/@fret_ui/hud_recipes" }
"@fret_ui/icons" = { path = "../registry/@fret_ui/icons" }
"@fret_ui/stories" = { path = "../registry/@fret_ui/stories" }
"@fret_ui/studio" = { path = "../registry/@fret_ui/studio" }
"#;

pub fn packages() -> &'static EmbeddedPackages {
    static PACKAGES: OnceLock<EmbeddedPackages> = OnceLock::new();
    PACKAGES.get_or_init(|| {
        let mut provider = BuiltinAssetProvider::new();
        let paths = provider
            .manifest()
            .packages
            .iter()
            .flat_map(|package| &package.assets)
            .map(|entry| entry.uri.as_str());
        EmbeddedPackages::new(Path::new("registry"), &mut provider, paths).unwrap()
    })
}

#[track_caller]
pub fn fixture(source: &str) -> UiBlueprint {
    package_fixture::load_fixture(packages(), source, &[]).unwrap()
}

#[track_caller]
pub fn source(uri: &str) -> &'static str {
    package_fixture::static_source(&mut BuiltinAssetProvider::new(), uri)
}
