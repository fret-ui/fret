#![forbid(unsafe_code)]

#[cfg(any(test, target_arch = "wasm32"))]
mod browser;
#[cfg(any(test, target_arch = "wasm32"))]
#[path = "../frame.rs"]
mod frame;
#[cfg(target_arch = "wasm32")]
#[path = "../present.rs"]
mod present;
#[cfg(any(test, target_arch = "wasm32"))]
mod renderer;
#[cfg(any(test, target_arch = "wasm32"))]
mod scene;
#[cfg(test)]
mod tests;

#[cfg(target_arch = "wasm32")]
fn error(message: impl std::fmt::Display) -> wasm_bindgen::JsError {
    wasm_bindgen::JsError::new(&message.to_string())
}

#[cfg(any(test, target_arch = "wasm32"))]
pub use browser::CodeIdeWeb;

fn main() {}
