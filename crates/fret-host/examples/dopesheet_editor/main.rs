//! Run with cargo run -p fret-host --example dopesheet_editor.
#[cfg(not(target_arch = "wasm32"))]
mod editor;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    editor::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {}
