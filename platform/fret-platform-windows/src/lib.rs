//! Native Windows services for the Fret host.
#![warn(missing_docs)]

#[cfg(any(target_os = "windows", test))]
pub mod clipboard;
mod dib;
#[cfg(target_os = "windows")]
pub mod environment;
#[cfg(any(target_os = "windows", test))]
mod ffi_guard;
#[cfg(target_os = "windows")]
pub mod file_dialog;
#[cfg(target_os = "windows")]
pub mod fs;
mod ime;
#[cfg(target_os = "windows")]
pub mod input;
#[cfg(target_os = "windows")]
pub mod modal_redraw;
#[cfg(target_os = "windows")]
pub mod process;
#[cfg(target_os = "windows")]
pub mod screen;
#[cfg(target_os = "windows")]
pub mod window;

#[cfg(target_os = "windows")]
pub use dib::DibPresenter;
pub use dib::{DibError, DibFrameMeta};
#[cfg(target_os = "windows")]
pub use ime::WindowsIme;
pub use ime::{Clause, PhysicalRect, PreeditClauseStyle, Stamp, Win32ImeEvent, attribute_clauses};
