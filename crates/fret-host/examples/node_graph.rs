//! Run interactively or pass `--capture <dir>` to export both Studio palettes.
#[cfg(not(target_arch = "wasm32"))]
#[path = "support/backend.rs"]
mod backend;

#[cfg(not(target_arch = "wasm32"))]
#[path = "node_graph/mod.rs"]
mod node_graph;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (host_backend, args) = backend::from_env()?;
    match args.as_slice() {
        [] => node_graph::run(host_backend),
        [flag, dir] if flag == "--capture" => node_graph::capture(std::path::Path::new(dir)),
        _ => Err("usage: node_graph [--backend auto|gpu|cpu] [--capture <dir>]".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
