#![cfg(not(target_arch = "wasm32"))]

#[path = "support/backdrop_replay.rs"]
mod backdrop_replay;
#[path = "../../fret-canvas/src/lib.rs"]
pub mod canvas;
#[path = "support/gpu_harness.rs"]
pub mod gpu_harness;
#[path = "support/pixel_fixtures.rs"]
mod pixel_fixtures;

use gpu_harness::{headless_gpu, read_pixels, sampled_texture, texture, write_texture as put};
use pixel_fixtures::*;

#[path = "support/atlas_pages.rs"]
mod atlas_pages;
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
#[path = "support/layers.rs"]
mod layers;
#[path = "support/materials_particles.rs"]
mod materials_particles;
#[path = "support/paint_slots.rs"]
mod paint_slots;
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
