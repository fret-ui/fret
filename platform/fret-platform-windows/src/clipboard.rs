//! Win32 registered formats and logical payload lengths.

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
