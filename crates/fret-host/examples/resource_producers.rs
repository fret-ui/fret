//! Run a hostless resource lifecycle with a real offscreen wgpu renderer.
#[cfg(not(target_arch = "wasm32"))]
#[path = "resource_producers/mod.rs"]
mod demo;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> demo::Result<()> {
    demo::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {}
