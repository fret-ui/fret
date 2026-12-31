#![forbid(unsafe_code)]

#[cfg(any(test, target_arch = "wasm32"))]
mod browser;
#[cfg(any(test, target_arch = "wasm32"))]
#[path = "../../../../crates/fret-host/examples/rich_document/cards.rs"]
pub mod cards;
#[cfg(any(test, target_arch = "wasm32"))]
#[path = "../../../../crates/fret-host/examples/rich_document/document.rs"]
pub mod document;
#[cfg(any(test, target_arch = "wasm32"))]
#[path = "../frame.rs"]
mod frame;
#[cfg(target_arch = "wasm32")]
#[path = "../present.rs"]
mod present;

#[cfg(target_arch = "wasm32")]
fn error(message: impl std::fmt::Display) -> wasm_bindgen::JsError {
    wasm_bindgen::JsError::new(&message.to_string())
}

fn main() {}

#[cfg(any(test, target_arch = "wasm32"))]
pub use browser::RichDocumentWeb;
