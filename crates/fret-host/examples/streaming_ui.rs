//! Move Planner, a native streaming relocation calculator.
//! Inspired by OpenAI Engineering, *How we built Intelligent UI in ChatGPT*.
//! https://openai.com/index/how-we-built-intelligent-ui/
//!
//! Run with `cargo run -p fret-host --example streaming_ui`.
//! Pass `-- --capture <dir>` for three GPU frames and a contact sheet.

#[cfg(not(target_arch = "wasm32"))]
#[path = "streaming_ui/mod.rs"]
mod showcase;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> showcase::Result<()> {
    use std::{ffi::OsStr, path::Path};

    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next(), args.next()) {
        (None, None, None) => showcase::run(),
        (Some(flag), Some(dir), None) if flag == OsStr::new("--capture") => {
            showcase::capture(Path::new(&dir))
        }
        _ => Err("usage: streaming_ui [--capture <dir>]".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
