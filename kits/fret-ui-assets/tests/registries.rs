#[path = "registries/accessibility.rs"]
mod accessibility;
#[path = "registries/app_gallery.rs"]
mod app_gallery;
#[path = "registries/app_inputs.rs"]
mod app_inputs;
#[path = "registries/app_navigation.rs"]
mod app_navigation;
#[path = "registries/catalog.rs"]
mod catalog;
#[path = "registries/component_behavior/mod.rs"]
mod component_behavior;
#[path = "fixtures/cpu_preview.rs"]
mod cpu_preview;
#[path = "fixtures/craft_harness.rs"]
pub mod craft_harness;
#[path = "registries/fixtures.rs"]
mod fixtures;
#[path = "registries/gallery.rs"]
mod gallery;
#[cfg(feature = "registry-goldens")]
#[path = "registries/goldens.rs"]
mod goldens;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../fret-test/tests/zag_matrix_app/live_access.rs"]
mod live_access;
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
#[path = "registries/studio_tokens.rs"]
mod studio_tokens;
#[path = "registries/style_scope.rs"]
mod style_scope;
#[path = "registries/visual_qa/mod.rs"]
mod visual_qa;

// Run the Zag cases that use the vertical kit dev dependencies in this existing binary.
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../fret-test/tests/zag_matrix_app/vertical_kits.rs"]
mod zag_app_vertical_kits;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../fret-test/tests/zag_matrix_studio/canvas.rs"]
mod zag_studio_canvas;

#[cfg(not(target_arch = "wasm32"))]
use fixtures::{keyed, mount_registry_fixture, tags};

// Keep the registry golden tests addressable by their existing exact names.

#[cfg(feature = "registry-goldens")]
#[test]
fn app_goldens_use_srgb_without_missing_glyphs() {
    goldens::app_goldens_use_srgb_without_missing_glyphs();
}

#[cfg(feature = "registry-goldens")]
#[test]
fn app_checkbox_states_and_toast_dismiss_render_visible_strokes() {
    goldens::app_checkbox_states_and_toast_dismiss_render_visible_strokes();
}

#[cfg(feature = "registry-goldens")]
#[test]
fn dual_registry_goldens_keep_both_palettes_in_the_same_surface() {
    palette::dual_registry_goldens_keep_both_palettes_in_the_same_surface();
}

#[cfg(feature = "registry-goldens")]
#[test]
fn studio_goldens_use_srgb() {
    goldens::studio_goldens_use_srgb();
}
