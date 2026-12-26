#[cfg(not(target_arch = "wasm32"))]
#[path = "../support/gpu_pool.rs"]
mod gpu_pool;

mod apg_conformance;
mod authored_layout_oracle;
mod base_controls;
mod composed_chaos;
mod conformance_boss_mechanisms;
mod conformance_collections_and_inputs;
mod conformance_fuzz_campaign;
mod conformance_hud;
mod conformance_overlays_and_focus;
mod conformance_receipt_lifecycle;
mod conformance_studio_and_game;
mod conformance_toast_and_menu;
mod driver;
mod harness;
#[cfg(all(feature = "golden", feature = "surface-audit"))]
mod matrix_capture;
mod matrix_smoke;
mod package_fixtures;
mod page_oracles;
mod perf_budgets;
mod preview_stability;
mod send_sync;
mod stress_citadel_stash;
mod stress_phantom_stage;
mod stress_pie_chaos;
mod tape;
mod ux_oracles;
mod zag_matrix_app;
mod zag_matrix_game_hud;
mod zag_matrix_studio;

#[cfg(feature = "surface-audit")]
#[path = "zag_matrix_game_hud/paint_probe.rs"]
mod paint_probe;

#[cfg(not(target_arch = "wasm32"))]
static NOOP_GPU: gpu_pool::GpuPool = gpu_pool::GpuPool::new(Some(wgpu::Backends::NOOP));
#[cfg(not(target_arch = "wasm32"))]
static PRIMARY_GPU: gpu_pool::GpuPool = gpu_pool::GpuPool::new(Some(wgpu::Backends::PRIMARY));
#[cfg(target_os = "macos")]
static METAL_GPU: gpu_pool::GpuPool = gpu_pool::GpuPool::new(Some(wgpu::Backends::METAL));
