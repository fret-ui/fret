//! Interactive macOS 26 Tahoe / iOS 26 Liquid Glass showcase demonstrating real-time
//! Snell meniscus refraction, Cauchy RGB chromatic dispersion, live `smin` liquid morphing
//! with damped spring physics, press-to-squish optical deformation, and accessibility
//! adaptations across both GPU (`fret-wgpu`) and CPU (`fret-cpu`) backends.
//!
//! Run with:
//! `cargo run -p fret-host --example liquid_glass -- [--backend auto|gpu|cpu]`
//!
//! Controls:
//! - Click and drag the floating glass lens to stretch and split/fuse the live liquid bridge
//!   with the anchor satellite droplet (press & hold for tactile press-to-squish optics)
//! - Click Control Center presets or press `1`–`4` (`Clear Apple`, `Frosted Panel`,
//!   `Crystal Lens`, `Dark Obsidian`)
//! - Click accessibility toggles or press `T` (`Reduce Transparency`) / `C` (`Increase Contrast`)
//! - Press Arrow keys to spring-nudge the lens (`Shift` + Arrow for larger steps), or `R` to reset
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod app;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../support/backend.rs"]
mod backend;
#[cfg(not(target_arch = "wasm32"))]
mod scene;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (host_backend, args) = backend::from_env()?;
    if !args.is_empty() {
        return Err("usage: liquid_glass [--backend auto|gpu|cpu]".into());
    }
    app::run(host_backend)
}

#[cfg(target_arch = "wasm32")]
fn main() {}
