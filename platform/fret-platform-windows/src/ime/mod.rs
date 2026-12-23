use std::ops::Range;

#[cfg(target_os = "windows")]
mod imm32;
pub mod store;
#[cfg(target_os = "windows")]
mod tsf;
#[cfg(target_os = "windows")]
mod window;

#[cfg(target_os = "windows")]
pub use tsf::{ImeHostBusy, defer_ime_locks};
#[cfg(target_os = "windows")]
pub use window::WindowsIme;

/// A rectangle in physical pixels relative to the HWND's client origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Input buffered by the Windows adapter for the owning host window.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Win32ImeEvent {
    Enabled,
    Preedit {
        text: String,
        selection_utf8: Option<(usize, usize)>,
        /// Range in the committed document. IMM32 uses the host selection.
        replacement_utf16: Option<Range<usize>>,
    },
    Commit(String),
    /// A terminal event produced synchronously by a key-down that TSF consumed.
    ConsumedKey(Box<Win32ImeEvent>),
    ReplaceRange {
        range: Range<usize>,
        text: String,
        /// Anchor and caret in the resulting document, in UTF-16 code units.
        selection: [usize; 2],
    },
    SetSelection([usize; 2]),
    Cancel,
    RequestLayout,
}
