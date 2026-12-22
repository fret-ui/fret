//! Pixel Art Water Tracker, inspired by Aadi Chowdhury.
//! https://x.com/AadiChowdhury7/status/2134355586468684206
//!
//! Run with `cargo run -p fret-host --example water_tracker`.
//! Pass `-- --capture <dir>` to capture six GPU states and their contact sheet.
//! Pour, splash, slosh, goal leap, undo vortex and window shake.

#[cfg(not(target_arch = "wasm32"))]
#[path = "water_tracker/mod.rs"]
mod tracker;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> tracker::Result<()> {
    use std::{ffi::OsStr, path::Path};

    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next(), args.next()) {
        (None, None, None) => tracker::run(),
        (Some(flag), Some(dir), None) if flag == OsStr::new("--capture") => {
            tracker::capture(Path::new(&dir))
        }
        _ => Err("usage: water_tracker [--capture <dir>]".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
