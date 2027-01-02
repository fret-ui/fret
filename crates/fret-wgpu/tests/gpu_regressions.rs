#![forbid(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]

#[path = "support/gpu_harness.rs"]
pub mod gpu_harness;

#[path = "gpu_regressions/plan39_gpu_debug_and_stats.rs"]
mod plan39_gpu_debug_and_stats;
#[path = "gpu_regressions/plan39_material_admission.rs"]
mod plan39_material_admission;
#[path = "gpu_regressions/plan39_world_sdf.rs"]
mod plan39_world_sdf;
#[path = "gpu_regressions/plan40_world_mtsdf.rs"]
mod plan40_world_mtsdf;
#[path = "gpu_regressions/shared_glyph_cache.rs"]
mod shared_glyph_cache;
#[path = "gpu_regressions/wave5c_upload_scroll.rs"]
mod wave5c_upload_scroll;
#[path = "gpu_regressions/wave6_plan15a.rs"]
mod wave6_plan15a;
#[path = "gpu_regressions/wave6_plan15c_wesl.rs"]
mod wave6_plan15c_wesl;

#[path = "gpu_regressions/backdrop_materials.rs"]
mod backdrop_materials;
#[path = "gpu_regressions/glyph_shading.rs"]
mod glyph_shading;
#[path = "gpu_regressions/liquid_glass.rs"]
mod liquid_glass;
