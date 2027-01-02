//! Win32 registered formats and logical payload lengths.

/// Raw top-down straight-alpha RGBA8 image payload used to synthesize `CF_DIBV5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaImage<'a> {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Tightly packed top-down straight-alpha RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: &'a [u8],
}

/// Failure to probe, read or publish a native clipboard representation.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The requested representation is absent or incomplete.
    ContentUnavailable,
    /// This session lacks the required clipboard protocol.
    Unsupported,
    /// The representation exceeds the caller's budget or the protocol limit.
    PayloadTooLarge,
    /// The underlying clipboard service failed.
    Native(String),
}

#[cfg(target_os = "windows")]
fn native_error(error: impl std::fmt::Display) -> ReadError {
    ReadError::Native(error.to_string())
}
#[cfg(target_os = "windows")]
mod native;
mod windows_mime;
#[cfg(target_os = "windows")]
pub use native::*;
pub use windows_mime::encode_dibv5;
