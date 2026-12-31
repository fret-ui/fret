//! Native rich document workbench with a deterministic CPU replay and PNG capture.
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
#[path = "rich_document/mod.rs"]
mod workbench;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> workbench::Result<()> {
    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next(), args.next()) {
        (None, None, None) => workbench::run(),
        (Some(flag), None, None) if flag == "--headless" => workbench::headless(),
        (Some(flag), Some(path), None) if flag == "--capture" => workbench::capture(path.as_ref()),
        _ => Err("usage: rich_document [--headless | --capture <png-path>]".into()),
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}
