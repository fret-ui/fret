use clipboard_win::{Clipboard, is_format_avail, raw, register_format};
use winsafe::HWND;

use super::{ReadError, RgbaImage, native_error, windows_mime};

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
    publish(&[(mime, bytes)], None, false)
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
        "image/*" => is_format_avail(CF_DIBV5) || named("PNG") || named("image/png"),
        other => named(other),
    })
}

/// Publish all representations under one ownership change.
pub fn set_all(formats: &[(&str, &[u8])]) -> Result<(), ReadError> {
    publish(formats, None, true)
}

/// Publish all representations under one ownership change, optionally synthesizing
/// `CF_DIBV5` alongside `"PNG"` / `"image/png"` for Win32 bitmap interop.
pub fn set_all_with_image(
    formats: &[(&str, &[u8])],
    image: Option<RgbaImage<'_>>,
) -> Result<(), ReadError> {
    publish(formats, image, true)
}

fn publish(
    formats: &[(&str, &[u8])],
    image: Option<RgbaImage<'_>>,
    standard: bool,
) -> Result<(), ReadError> {
    use clipboard_win::formats::CF_DIBV5;
    use clipboard_win::options::NoClear;
    // Validate inputs, UTF-8 text payloads, DIBV5 image encoding, and length metadata
    // before touching the OS clipboard.
    let lengths = windows_mime::build_length_records(formats, standard)?;
    let dibv5 = if standard {
        image.map(windows_mime::encode_dibv5).transpose()?
    } else {
        None
    };
    let mut prepared = Vec::with_capacity(formats.len());
    for &(mime, bytes) in formats {
        match mime {
            "text/plain" if standard => {
                prepared.push((None, None, mime, bytes));
            }
            "text/html" if standard => {
                prepared.push((Some(format_id("HTML Format")?), None, mime, bytes));
            }
            _ => {
                let primary = format_id(mime)?;
                let png = if standard && mime == "image/png" {
                    Some(format_id("PNG")?)
                } else {
                    None
                };
                prepared.push((Some(primary), png, mime, bytes));
            }
        }
    }
    let length_format = (!lengths.is_empty())
        .then(|| format_id(LENGTH_FORMAT))
        .transpose()?;

    let owner = HWND::GetActiveWindow().map_or_else(std::ptr::null_mut, |owner| owner.ptr());
    let _opened = Clipboard::new_attempts_for(owner, 10).map_err(native_error)?;
    raw::empty().map_err(native_error)?;
    for (primary, png, mime, bytes) in prepared {
        match mime {
            "text/plain" if standard => {
                let text = std::str::from_utf8(bytes).map_err(native_error)?;
                raw::set_string_with(text, NoClear).map_err(native_error)?;
            }
            "text/html" if standard => {
                let html = std::str::from_utf8(bytes).map_err(native_error)?;
                raw::set_html_with(primary.unwrap(), html, NoClear).map_err(native_error)?;
            }
            _ => {
                let payload = if bytes.is_empty() { &[0] } else { bytes };
                raw::set_without_clear(primary.unwrap(), payload).map_err(native_error)?;
                if let Some(png_id) = png {
                    raw::set_without_clear(png_id, payload).map_err(native_error)?;
                }
            }
        }
    }
    if let Some(dib_bytes) = &dibv5 {
        raw::set_without_clear(CF_DIBV5, dib_bytes).map_err(native_error)?;
    }
    if let Some(length_id) = length_format {
        raw::set_without_clear(length_id, &lengths).map_err(native_error)?;
    }
    Ok(())
}
