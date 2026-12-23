use std::time::Duration;

use fret_core::{ShortcutPlatform, layout::Direction};
use fret_data::DataStore;
use fret_test::FretTester;

use crate::craft_harness::SceneBuilder;

pub const SIZE: [u32; 2] = [900, 440];

const SOURCE: &str = r#"@fret(1)
import { AppShellPreview } from "@fret_ui/stories/app/app_shell.fret"
import { light, dark, high_contrast } from "@fret_ui/app"

extern rail: Bool
extern preferred_width: Number

export component Scene() {
    frame(w: 100vw, h: 100vh) @theme(apply: THEME) {
        AppShellPreview(collapsed <=> rail, expanded_width <=> preferred_width)
    }
}
"#;

pub fn mount(
    theme: &str,
    direction: Direction,
    scale: f32,
    collapsed: bool,
    platform: ShortcutPlatform,
) -> FretTester {
    let mut store = DataStore::new();
    let rail = store.path("rail");
    let width = store.path("preferred_width");
    assert!(store.set(rail, collapsed.into()));
    assert!(store.set(width, 204.0.into()));
    let mut ui = SceneBuilder::new(&SOURCE.replace("THEME", theme), SIZE)
        .store(store)
        .direction(direction)
        .font_scale(scale)
        .high_contrast(theme == "high_contrast")
        .mount();
    ui.tree.set_shortcut_platform(platform);
    ui.pump(Duration::ZERO).unwrap();
    ui
}
