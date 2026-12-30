// The visual QA scenarios are shared by both runners. Select the pixel probes by
// test target so enabling registry-goldens never changes the CPU suite.
macro_rules! gpu_only {
    ($($tokens:tt)*) => {};
}

macro_rules! cpu_only {
    ($($tokens:tt)*) => { $($tokens)* };
}

#[path = "registries/accessibility.rs"]
mod accessibility;
#[path = "registries/app_gallery.rs"]
mod app_gallery;
#[path = "registries/app_inputs.rs"]
mod app_inputs;
#[path = "registries/app_navigation.rs"]
mod app_navigation;
#[path = "registries/app_patterns.rs"]
mod app_patterns;
#[path = "registries/app_virtual_grid.rs"]
mod app_virtual_grid;
#[path = "registries/catalog.rs"]
mod catalog;
#[path = "registries/component_behavior/mod.rs"]
mod component_behavior;
#[path = "fixtures/cpu_preview.rs"]
mod cpu_preview;
#[path = "fixtures/craft_harness.rs"]
pub mod craft_harness;
#[path = "fixtures/dynamic_scene.rs"]
mod dynamic_scene;
#[path = "registries/dynamic_state.rs"]
mod dynamic_state;
#[path = "registries/fixtures.rs"]
mod fixtures;
#[path = "registries/gallery.rs"]
mod gallery;
#[path = "fixtures/grouped_choices.rs"]
mod grouped_choices;
#[path = "registries/kbd.rs"]
mod kbd;
#[path = "registries/menus.rs"]
mod menus;
#[path = "registries/outliner.rs"]
mod outliner;
#[path = "fixtures/packages.rs"]
pub mod package_fixtures;
#[path = "registries/palette.rs"]
mod palette;
#[path = "registries/selection.rs"]
mod selection;
#[path = "registries/studio_controls.rs"]
mod studio_controls;
#[path = "registries/studio_editors.rs"]
mod studio_editors;
#[path = "registries/studio_tokens.rs"]
mod studio_tokens;
#[path = "registries/studio_virtual.rs"]
mod studio_virtual;
#[path = "registries/style_scope.rs"]
mod style_scope;
#[path = "registries/visual_qa/mod.rs"]
mod visual_qa;

// Run the Zag cases that use the vertical kit dev dependencies in this existing binary.
#[cfg(not(target_arch = "wasm32"))]
#[path = "registries/vertical_kits.rs"]
mod zag_app_vertical_kits;
#[cfg(not(target_arch = "wasm32"))]
#[path = "registries/studio_canvas.rs"]
mod zag_studio_canvas;

#[cfg(not(target_arch = "wasm32"))]
use fixtures::{keyed, mount_registry_fixture, tags};

#[path = "pixel_goldens/cpu.rs"]
mod cpu_goldens;
#[path = "fixtures/date_range.rs"]
mod date_range;
#[path = "pixel_goldens/fixture.rs"]
mod pixel_fixture;
mod skins;
#[cfg(feature = "manifest-json")]
#[path = "stories_catalog/mod.rs"]
mod stories_catalog;

#[cfg(feature = "manifest-json")]
#[path = "fixtures/story_batches.rs"]
mod story_batches;
