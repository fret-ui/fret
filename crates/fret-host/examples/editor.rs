//! Run with `cargo run --release -p fret-host --features dev --example editor`.
//! Use `--headless` for offscreen scrolling and frame timing, `--smoke` for automatic contained docking, or `--smoke-drag` to float and redock with a mouse.
//! Release headless runs enforce the outliner's 8.33 ms budget. In debug, pass `--enforce-budget`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(not(target_arch = "wasm32"))]
#[path = "editor/mod.rs"]
mod native;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(target_arch = "wasm32"))]
    native::run()?;
    Ok(())
}
