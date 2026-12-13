use fret_core::layout::Direction;
use fret_data::{DataStore, UiBlueprint};
use fret_test::FretTester;

use crate::craft_harness::{INTER, MONO, pin_fonts};

pub(super) const CJK: &[u8] =
    include_bytes!("../../../../crates/fret-wgpu/tests/fixtures/atlas_cjk.otf");

const MANIFEST: &str = r#"
[package]
name = "pixel_fixtures"
version = "1.0.0"
role = "app"
entry = "src/scene.fret"

[fonts.families]
Inter = { files = ["fonts/InterVariable.ttf"] }
"JetBrains Mono" = { files = ["fonts/JetBrainsMonoVariable.ttf"] }
"Fret Atlas CJK" = { files = ["fonts/atlas_cjk.otf"] }
"#;

pub(super) fn fixture(
    source: &str,
    viewport: [u32; 2],
    dpi: f32,
    locale: &str,
    direction: Direction,
) -> FretTester {
    let mut store = DataStore::new();
    store.set_system_locale(Some(locale), direction);
    let dark_mode = store.key::<bool>("dark_mode");
    assert!(store.set_typed(dark_mode, false));
    let blueprint = UiBlueprint::from_package_files(
        "fixture",
        [
            ("fixture/fret.toml", MANIFEST.as_bytes()),
            ("fixture/src/scene.fret", source.as_bytes()),
            ("fixture/fonts/InterVariable.ttf", INTER),
            ("fixture/fonts/JetBrainsMonoVariable.ttf", MONO),
            ("fixture/fonts/atlas_cjk.otf", CJK),
        ]
        .map(|(path, bytes)| (path.into(), bytes.to_vec())),
    )
    .unwrap();
    let mut ui = FretTester::mount_with_store(
        blueprint,
        "Scene",
        (viewport[0] as f32, viewport[1] as f32),
        &[],
        store,
    )
    .unwrap();
    pin_fonts(&mut ui, &[INTER, MONO, CJK]);
    ui.set_scale_factor(dpi).unwrap();
    ui.set_screen_overlay(true);
    ui
}
