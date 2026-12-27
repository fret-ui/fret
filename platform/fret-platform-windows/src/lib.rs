//! Native Windows services for the Fret host. The text store model is platform independent.

#[cfg(target_os = "windows")]
pub mod fs;
mod ime;

#[cfg(target_os = "windows")]
pub use ime::{ImeHostBusy, WindowsIme, defer_ime_locks};
pub use ime::{PhysicalRect, Win32ImeEvent, store};
