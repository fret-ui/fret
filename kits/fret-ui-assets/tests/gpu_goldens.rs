#![cfg(feature = "registry-goldens")]

// The visual QA scenarios are shared by both runners. Select the pixel probes by
// test target so enabling registry-goldens never changes the CPU suite.
macro_rules! gpu_only {
    ($($tokens:tt)*) => { $($tokens)* };
}

macro_rules! cpu_only {
    ($($tokens:tt)*) => {};
}

#[path = "fixtures/craft_harness.rs"]
pub mod craft_harness;
#[path = "fixtures/dynamic_scene.rs"]
mod dynamic_scene;
mod dynamic_state_goldens;
#[path = "registries/fixtures.rs"]
mod fixtures;
#[path = "registries/gallery.rs"]
mod gallery;
#[path = "gpu_goldens/game_hud.rs"]
mod game_hud;
#[path = "fixtures/inspector_color.rs"]
mod inspector_color;
#[path = "registries/outliner.rs"]
mod outliner;
#[path = "fixtures/packages.rs"]
pub mod package_fixtures;
#[path = "registries/palette.rs"]
mod palette;
#[path = "pixel_goldens/fixture.rs"]
mod pixel_fixture;
#[path = "pixel_goldens/gpu.rs"]
mod pixel_goldens;
#[path = "gpu_goldens/registries.rs"]
mod registry_goldens;
#[path = "registries/visual_qa/mod.rs"]
mod visual_qa;
#[path = "w2b_kit_goldens/mod.rs"]
mod w2b_kit_goldens;

use std::sync::{Mutex, MutexGuard, OnceLock};

use fret_test::{
    FretTester,
    golden::{Capture, GoldenError, GoldenRenderer},
};

// libtest shares the device and atlas across ordinary captures. Tests with custom
// bindings or cold-atlas assertions keep an isolated renderer.
fn gpu_renderer() -> MutexGuard<'static, GoldenRenderer> {
    static RENDERER: OnceLock<Mutex<GoldenRenderer>> = OnceLock::new();
    RENDERER
        .get_or_init(|| Mutex::new(GoldenRenderer::new().expect("goldens require a GPU adapter")))
        .lock()
        .expect("lock the golden renderer")
}

fn capture_gpu(ui: &FretTester, size: [u32; 2]) -> Result<Capture, GoldenError> {
    gpu_renderer().capture(ui, size)
}

// Keep the registry golden tests addressable by their existing exact names.

#[test]
fn app_goldens_use_srgb_without_missing_glyphs() {
    registry_goldens::app_goldens_use_srgb_without_missing_glyphs();
}

#[test]
fn app_checkbox_states_and_toast_dismiss_render_visible_strokes() {
    registry_goldens::app_checkbox_states_and_toast_dismiss_render_visible_strokes();
}

#[test]
fn dual_registry_goldens_keep_both_palettes_in_the_same_surface() {
    registry_goldens::dual_registry_goldens_keep_both_palettes_in_the_same_surface();
}

#[test]
fn studio_goldens_use_srgb() {
    registry_goldens::studio_goldens_use_srgb();
}
