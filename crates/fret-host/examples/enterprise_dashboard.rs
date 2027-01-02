//! Run interactively or pass `--capture <dir>` to render the workspace offscreen.
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
#[path = "support/backend.rs"]
mod backend;

#[cfg(not(target_arch = "wasm32"))]
#[path = "enterprise_dashboard/mod.rs"]
mod dashboard;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> dashboard::Result<()> {
    let (host_backend, args) = backend::from_env()?;
    match args.as_slice() {
        [] => dashboard::run(host_backend),
        [flag, dir] if flag == "--capture" => dashboard::capture(dir.as_ref()),
        _ => Err("usage: enterprise_dashboard [--backend auto|gpu|cpu] [--capture <dir>]".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
