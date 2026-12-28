//! Main-thread AppKit text input and a portable, synchronous UTF-16 shadow.
pub mod store;
pub use store::{InsertKind, LogicalRect, MacOsImeEvent, MacOsShadowState, PreeditClauseStyle};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MacOsIme;
