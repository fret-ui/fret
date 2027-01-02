#![forbid(unsafe_code)]

//! Interactive showcase of `fret-table` (backed by `gridloom-core 0.2.0`).
//!
//! Demonstrates multi-level column groups, pinned left/right columns, hierarchical
//! TreeGrid disclosure with `PreserveExpansion`, root grouping with sticky group headers
//! and collapsed-group aggregates, live column facet filter chips, variable row heights,
//! 10,000-row dual-axis virtualization, marquee cell selection, bounded TSV/CSV clipboard
//! export, Dark/Light/High-Contrast themes, and LTR/RTL mirroring.
//!
//! Run from the repository root:
//! `cargo run --release -p fret-host --example table_showcase -- [--backend auto|gpu|cpu]`
//! Pass `--headless` to verify all showcase states offscreen without opening a window,
//! or `--dump-dir <dir>` to also save rendered PNG captures.

#[cfg(not(target_arch = "wasm32"))]
#[path = "support/backend.rs"]
mod backend;

#[cfg(not(target_arch = "wasm32"))]
#[path = "table_showcase/mod.rs"]
mod native;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (host_backend, args) = backend::from_env()?;
    native::run(host_backend, &args)
}

#[cfg(target_arch = "wasm32")]
fn main() {}
