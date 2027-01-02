//! macOS desktop services and a portable, synchronous UTF-16 text input shadow.
//!
//! The shadow store is available on every target. Native adapters require macOS.
//! Enable `hot-reload` to watch directories for atomic file replacements.
#![warn(missing_docs)]

#[cfg(all(target_os = "macos", feature = "hot-reload"))]
pub mod atomic_save;
#[cfg(target_os = "macos")]
pub mod clipboard;
#[cfg(target_os = "macos")]
pub mod environment;
#[cfg(any(target_os = "macos", test))]
mod ffi_guard;
#[cfg(target_os = "macos")]
pub mod file_dialog;
#[cfg(target_os = "macos")]
pub mod input;
#[cfg(target_os = "macos")]
pub mod screen;
#[cfg(target_os = "macos")]
pub mod window;

pub mod store;
pub use store::{InsertKind, LogicalRect, MacOsImeEvent, MacOsShadowState, PreeditClauseStyle};
#[cfg(target_os = "macos")]
mod iosurface;
#[cfg(target_os = "macos")]
pub use iosurface::{IosurfaceFrameMeta, IosurfacePresenter};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MacOsIme;
#[cfg(target_os = "macos")]
mod menu;
#[cfg(target_os = "macos")]
pub use menu::*;
