#![forbid(unsafe_code)]
#![cfg(all(feature = "vello", not(target_arch = "wasm32")))]

#[path = "support/gpu_harness.rs"]
pub mod gpu_harness;

#[path = "vello_layer/vector_backend_calibration.rs"]
mod vector_backend_calibration;
#[path = "vello_layer/vello_layer.rs"]
mod vello_layer;
