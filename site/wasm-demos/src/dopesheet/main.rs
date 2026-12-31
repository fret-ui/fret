#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#![forbid(unsafe_code)]

#[cfg(any(test, target_arch = "wasm32"))]
mod browser;
#[cfg(any(test, target_arch = "wasm32"))]
#[path = "../frame.rs"]
mod frame;
#[cfg(any(test, target_arch = "wasm32"))]
#[path = "../input.rs"]
mod input;
#[cfg(target_arch = "wasm32")]
#[path = "../present.rs"]
mod present;

#[cfg(target_arch = "wasm32")]
fn error(message: impl std::fmt::Display) -> wasm_bindgen::JsError {
    wasm_bindgen::JsError::new(&message.to_string())
}

fn main() {}

#[cfg(any(test, target_arch = "wasm32"))]
pub use browser::DopesheetWeb;
