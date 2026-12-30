//! Native Windows services for the Fret host.

#[cfg(target_os = "windows")]
pub mod fs;
mod ime;

#[cfg(target_os = "windows")]
pub use ime::WindowsIme;
pub use ime::{Clause, PhysicalRect, PreeditClauseStyle, Stamp, Win32ImeEvent, attribute_clauses};
