//! Native rich document workbench with a deterministic CPU replay and PNG capture.
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
#[path = "support/backend.rs"]
mod backend;

#[cfg(not(target_arch = "wasm32"))]
#[path = "rich_document/mod.rs"]
mod workbench;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> workbench::Result<()> {
    let (host_backend, args) = backend::from_env()?;
    match args.as_slice() {
        [] => workbench::run(host_backend),
        [flag] if flag == "--headless" => workbench::headless(),
        [flag, path] if flag == "--capture" => workbench::capture(path.as_ref()),
        _ => Err(
            "usage: rich_document [--backend auto|gpu|cpu] [--headless | --capture <png-path>]"
                .into(),
        ),
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}
