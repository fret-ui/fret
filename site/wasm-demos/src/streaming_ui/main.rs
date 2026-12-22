#![forbid(unsafe_code)]

#[cfg(any(test, target_arch = "wasm32"))]
#[path = "browser.rs"]
mod browser;

fn main() {}
