//! Run with `cargo run -p fret-host --example dopesheet_editor -- [--backend auto|gpu|cpu]`.
#[cfg(not(target_arch = "wasm32"))]
#[path = "../support/backend.rs"]
mod backend;
#[cfg(not(target_arch = "wasm32"))]
mod editor;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (host_backend, args) = backend::from_env()?;
    if !args.is_empty() {
        return Err("usage: dopesheet_editor [--backend auto|gpu|cpu]".into());
    }
    editor::run(host_backend)
}

#[cfg(target_arch = "wasm32")]
fn main() {}
