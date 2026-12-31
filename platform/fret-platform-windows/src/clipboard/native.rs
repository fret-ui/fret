use clipboard_win::{Clipboard, is_format_avail, raw, register_format};
use winsafe::HWND;

use super::{ReadError, native_error, windows_mime};

const LENGTH_FORMAT: &str = "Fret Clipboard MIME Length v2";

fn format_id(name: &str) -> Result<u32, ReadError> {
    register_format(&windows_mime::registration_name(name))
        .map(std::num::NonZeroU32::get)
        .ok_or_else(|| native_error("RegisterClipboardFormat failed"))
}

/// Read one named format within the logical byte limit.
pub fn get(mime: &str, limit: usize) -> Result<Vec<u8>, ReadError> {
    let _opened = Clipboard::new_attempts(10).map_err(native_error)?;
    let format = clipboard_win::EnumFormats::new()
        .filter_map(|id| raw::format_name_big(id).map(|name| (id, name)))
        .find_map(|(id, name)| name.eq_ignore_ascii_case(mime).then_some(id))
        .ok_or(ReadError::ContentUnavailable)?;
    let logical_size = match register_format(LENGTH_FORMAT).filter(|id| is_format_avail(id.get())) {
        Some(length) => windows_mime::read_padding_record(mime, raw::size(length.get()), |out| {
            raw::get(length.get(), out).map_err(native_error)
        })?,
        None => None,
    };
    let native_size = raw::size(format).ok_or(ReadError::ContentUnavailable)?;
    windows_mime::read_payload(native_size.get(), logical_size, limit, |out| {
        raw::get(format, out).map_err(native_error)
    })
}

/// Replace the clipboard with one named binary representation.
pub fn set(mime: &str, bytes: &[u8]) -> Result<(), ReadError> {
    publish(&[(mime, bytes)], false)
}

/// Check native format metadata without reading its payload.
pub fn has(mime: &str) -> Result<bool, ReadError> {
    use clipboard_win::formats::{CF_DIBV5, CF_UNICODETEXT};
    let _opened = Clipboard::new_attempts(10).map_err(native_error)?;
    let named = |name: &str| {
        clipboard_win::EnumFormats::new().any(|id| {
            raw::format_name_big(id).is_some_and(|actual| actual.eq_ignore_ascii_case(name))
        })
    };
    Ok(match mime {
        "text/plain" => is_format_avail(CF_UNICODETEXT),
        "text/html" => named("HTML Format"),
        "image/*" => is_format_avail(CF_DIBV5) || named("PNG"),
        other => named(other),
    })
}

/// Publish all representations under one ownership change.
pub fn set_all(formats: &[(&str, &[u8])]) -> Result<(), ReadError> {
    publish(formats, true)
}

fn publish(formats: &[(&str, &[u8])], standard: bool) -> Result<(), ReadError> {
    use clipboard_win::options::NoClear;
    let owner = HWND::GetActiveWindow().map_or_else(std::ptr::null_mut, |owner| owner.ptr());
    let _opened = Clipboard::new_attempts_for(owner, 10).map_err(native_error)?;
    raw::empty().map_err(native_error)?;
    let mut lengths = Vec::new();
    for &(mime, bytes) in formats {
        match mime {
            "text/plain" if standard => {
                raw::set_string_with(std::str::from_utf8(bytes).map_err(native_error)?, NoClear)
                    .map_err(native_error)?
            }
            "text/html" if standard => raw::set_html_with(
                format_id("HTML Format")?,
                std::str::from_utf8(bytes).map_err(native_error)?,
                NoClear,
            )
            .map_err(native_error)?,
            _ => {
                let payload = if bytes.is_empty() { &[0] } else { bytes };
                raw::set_without_clear(format_id(mime)?, payload).map_err(native_error)?;
                if standard && mime == "image/png" {
                    raw::set_without_clear(format_id("PNG")?, payload).map_err(native_error)?;
                }
                lengths.extend(windows_mime::length_record(mime, bytes.len()));
            }
        }
    }
    // The offer has at most one custom MIME label (255 bytes) plus image/png.
    if !lengths.is_empty() {
        raw::set_without_clear(format_id(LENGTH_FORMAT)?, &lengths).map_err(native_error)?;
    }
    Ok(())
}
