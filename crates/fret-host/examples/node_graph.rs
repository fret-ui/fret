//! Run interactively or pass --capture <dir> to export both Studio palettes.
#[cfg(not(target_arch = "wasm32"))]
#[path = "node_graph/mod.rs"]
mod node_graph;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => node_graph::run(),
        [flag, dir] if flag == "--capture" => node_graph::capture(std::path::Path::new(dir)),
        _ => Err("usage: node_graph [--capture <dir>]".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
