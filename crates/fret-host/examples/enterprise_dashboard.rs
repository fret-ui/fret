//! Run interactively or pass `--capture <dir>` to render the workspace offscreen.
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
#[path = "enterprise_dashboard/mod.rs"]
mod dashboard;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> dashboard::Result<()> {
    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next(), args.next()) {
        (None, None, None) => dashboard::run(),
        (Some(flag), Some(dir), None) if flag == "--capture" => dashboard::capture(dir.as_ref()),
        _ => Err("usage: enterprise_dashboard [--capture <dir>]".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
