//! Interactive GPU macOS 26 Tahoe / iOS 26 Liquid Glass showcase demonstrating real-time
//! `circleMap` meniscus lensing, 7-band corner-weighted spectral dispersion, live `smin`
//! multi-capsule liquid morphing with damped spring physics, pointer-tracking press highlights,
//! velocity-driven anisotropic stretch, and accessibility adaptations on `fret-wgpu`.
//!
//! Run with:
//! `cargo run -p fret-host --example liquid_glass`
//!
//! Controls:
//! - Scroll with mouse wheel or trackpad to slide colorful photography live behind the
//!   floating Liquid Glass top bars, draggable morph lens, and bottom Tab Bar
//! - Click and drag the floating glass lens to stretch and split/fuse the live `smin` bridge
//!   with the companion droplet (press & hold for tactile press-to-squish + radial highlight)
//! - Click top preset pills or press `1`–`4` (`Clear`, `Regular`, `Lens`, `Dark`)
//! - Click bottom Tab Bar items (`Library`, `Collections`, `Favorites`, `Albums`) to slide the
//!   active tab pill smoothly
//! - Click `T` / `C` or press `T` (`Reduce Transparency`) / `C` (`Increase Contrast`)
//! - Press Arrow keys to spring-nudge the lens (`Shift` + Arrow for larger steps), or `R` to reset
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod app;
#[cfg(not(target_arch = "wasm32"))]
mod scene;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    app::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {}
