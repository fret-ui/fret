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
            .packages()
            .iter()
            .flat_map(|package| package.assets())
            .map(|entry| entry.uri());
        EmbeddedPackages::new(Path::new("registry"), &mut provider, paths).unwrap()
    })
}

#[track_caller]
pub fn fixture(source: &str) -> UiBlueprint {
    package_fixture::load_fixture(packages(), source, &[]).unwrap()
}

#[track_caller]
pub fn compile(
    source: &str,
    tags: &[fret_data::patch::CustomTagSpec],
) -> std::sync::Arc<fret_data::patch::CompiledModule> {
    package_fixture::compile_fixture(packages(), source, &[], tags).unwrap()
}

#[track_caller]
pub fn source(uri: &str) -> &'static str {
    package_fixture::static_source(&mut BuiltinAssetProvider::new(), uri)
}

#[cfg(feature = "surface-audit")]
pub fn open_plugin_palette(ui: &mut fret_test::FretTester) {
    use fret_data::UiValue;
    let actions = ui.take_output().into_actions();
    let [
        fret_core::UiAction::Trigger {
            action,
            payload: Some(UiValue::Object(request)),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected fallback, got {actions:?}")
    };
    assert_eq!(
        ui.store.action_interner().resolve(*action),
        Some("fallback")
    );
    let UiValue::U64(branch) = request["branch"] else {
        panic!("missing branch key")
    };
    assert_eq!(branch, 7);
    let commands = fret_ui_assets::menu_fallback_commands(&request["items"], branch);
    let rows = commands.as_list().unwrap();
    assert_eq!(rows.len(), 2);
    let path = ui.store.path("commands");
    assert!(ui.store.set(path, commands));
    ui.pump_until_settled().unwrap();
    let path = ui.store.path("palette");
    assert!(ui.store.set(path, true.into()));
    ui.pump(std::time::Duration::from_millis(16)).unwrap();
    ui.pump_until_settled().unwrap();
}
