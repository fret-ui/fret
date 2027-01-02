//! Pixel Art Water Tracker, inspired by Aadi Chowdhury.
//! https://x.com/AadiChowdhury7/status/2134355586468684206
//!
//! Run with `cargo run -p fret-host --example water_tracker [-- --backend auto|gpu|cpu]`.
//! Pass `-- --capture <dir>` to capture six GPU states and their contact sheet.
//! Pour, splash, slosh, goal leap, undo vortex and window shake.

#[cfg(not(target_arch = "wasm32"))]
#[path = "support/backend.rs"]
mod backend;
#[cfg(not(target_arch = "wasm32"))]
#[path = "water_tracker/mod.rs"]
mod tracker;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> tracker::Result<()> {
    use std::{ffi::OsStr, path::Path};

    let (backend, remaining) = backend::from_env()?;
    let mut args = remaining.into_iter();
    match (args.next(), args.next(), args.next()) {
        (None, None, None) => tracker::run(backend),
        (Some(flag), Some(dir), None) if flag == OsStr::new("--capture") => {
            tracker::capture(Path::new(&dir))
        }
        _ => Err("usage: water_tracker [--backend auto|gpu|cpu] [--capture <dir>]".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
