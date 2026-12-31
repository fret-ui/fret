#![forbid(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]

#[path = "pixel_tests/headless.rs"]
mod headless;
#[path = "pixel_tests/pixel_goldens.rs"]
mod pixel_goldens;
#[path = "pixel_tests/send_sync.rs"]
mod send_sync;
#[path = "pixel_tests/small_text_calibration.rs"]
mod small_text_calibration;
#[path = "pixel_tests/worldspace_dolly.rs"]
mod worldspace_dolly;

#[path = "support/backdrop_replay.rs"]
mod backdrop_replay;
#[path = "support/gpu_harness.rs"]
pub mod gpu_harness;
#[path = "support/pixel_fixtures.rs"]
mod pixel_fixtures;

use gpu_harness::{headless_gpu, read_pixels, sampled_texture, texture, write_texture as put};
use pixel_fixtures::*;

#[path = "support/atlas_pages.rs"]
mod atlas_pages;
#[path = "support/canvas_materials.rs"]
mod canvas_materials;
#[path = "support/clipping.rs"]
mod clipping;
#[path = "support/external_textures.rs"]
mod external_textures;
#[path = "support/feathered_wires.rs"]
mod feathered_wires;
#[path = "support/glyph_effects.rs"]
mod glyph_effects;
#[path = "support/glyph_weight.rs"]
mod glyph_weight;
#[path = "support/layer_effects.rs"]
mod layer_effects;
#[path = "support/layers.rs"]
mod layers;
#[path = "support/materials_particles.rs"]
mod materials_particles;
#[path = "support/p55_wave2.rs"]
mod p55_wave2;
#[path = "support/paint_slots.rs"]
mod paint_slots;
#[path = "support/plan85_color_editor.rs"]
mod plan85_color_editor;
#[path = "support/presentation.rs"]
mod presentation;
#[path = "support/production_ratchets.rs"]
mod production_ratchets;
#[path = "support/projective_clipping.rs"]
mod projective_clipping;
#[path = "support/quad_compositing.rs"]
mod quad_compositing;
#[path = "support/quad_style.rs"]
mod quad_style;
#[path = "support/render_slots.rs"]
mod render_slots;
#[path = "support/retained_state.rs"]
mod retained_state;
#[path = "support/screen_polish.rs"]
mod screen_polish;
#[path = "support/sprite_sampling.rs"]
mod sprite_sampling;
#[path = "support/staging_ring.rs"]
mod staging_ring;
#[path = "support/text_glyphs.rs"]
mod text_glyphs;
#[path = "support/transforms_depth.rs"]
mod transforms_depth;
#[path = "support/vector_icon.rs"]
mod vector_icon;

#[path = "support/readback_gpu.rs"]
mod readback_gpu;

#[test]
fn draw_list_parity_matrix_matches_cpu() {
    use fret_render::test_support::{CASES, SIZE};
    use fret_wgpu::{WgpuUiRenderer, test_support::parity};

    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    for &case in CASES {
        let scene = case.build();
        let cpu = fret_cpu::test_support::render_scene(&scene);
        for &format in parity::formats(case) {
            let actual = parity::render_scene(&gpu, &mut renderer, &scene, format);
            parity::assert_pixels(
                "native-wgpu",
                case,
                format,
                &actual,
                &cpu,
                |name, gpu, cpu, diff| {
                    for (label, pixels) in [("gpu", gpu), ("cpu", cpu), ("diff", diff)] {
                        gpu_harness::capture_artifact(&format!("{name}-{label}.png"), SIZE, pixels);
                    }
                },
            );
        }
    }
}
