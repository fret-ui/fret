//! Clipboard access shared by all native windows in a host session.

use std::{borrow::Cow, fmt};

use thiserror::Error;
use unicode_segmentation::UnicodeSegmentation;

const MIME_LABEL_MAX: usize = 127;
pub(super) const TEXT_INPUT_LIMIT: usize = 1024 * 1024;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ClipboardError {
    #[error("{0} is unavailable on the current clipboard backend")]
    Unsupported(&'static str),
    #[error("the clipboard has no content in the requested format")]
    ContentUnavailable,
    #[error("clipboard image must contain exactly width × height × 4 RGBA bytes")]
    InvalidImage,
    #[error("clipboard MIME type must be a bare type/subtype")]
    InvalidMime,
    #[error("clipboard offers must contain a non-empty representation")]
    EmptyOffer,
    #[error("clipboard payload exceeds the native transfer limit")]
    PayloadTooLarge,
    #[error("native clipboard operation failed: {0}")]
    Native(String),
}

/// A selected clipboard representation. `image/*` requests a decoded RGBA8 image;
/// an exact binary MIME name requests its encoded payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPayload {
    Text(String),
    Html(String),
    Image(ClipboardImage),
    Binary { mime: String, bytes: Vec<u8> },
}

impl ClipboardPayload {
    fn byte_len(&self) -> usize {
        match self {
            Self::Text(text) | Self::Html(text) => text.len(),
            Self::Image(image) => image.rgba().len(),
            Self::Binary { bytes, .. } => bytes.len(),
        }
    }
}

/// One clipboard item with optional fallback representations. Setting the same
/// slot again replaces it. Binary data has its own, application-defined MIME name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardOffer {
    text: Option<String>,
    html: Option<String>,
    image: Option<ClipboardImage>,
    binary: Option<(String, Vec<u8>)>,
}

impl ClipboardOffer {
    pub fn new() -> Self {
        Self::default()
    }
    /// Borrow the plain representation without accessing the system clipboard.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
    /// Borrow the HTML representation.
    pub fn html(&self) -> Option<&str> {
        self.html.as_deref()
    }
    /// Borrow the normalized MIME type and its application-defined payload.
    pub fn binary(&self) -> Option<(&str, &[u8])> {
        self.binary
            .as_ref()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
    }
    #[must_use]
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }
    #[must_use]
    pub fn with_html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }
    #[must_use]
    pub fn with_image(mut self, image: ClipboardImage) -> Self {
        self.image = Some(image);
        self
    }
    pub fn with_binary(
        mut self,
        mime: &str,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<Self, ClipboardError> {
        let mime = mime_name(mime)?;
        if matches!(mime.as_ref(), "text/plain" | "text/html") {
            return Err(ClipboardError::InvalidMime);
        }
        let bytes = bytes.into();
        if bytes.is_empty() {
            return Err(ClipboardError::EmptyOffer);
        }
        self.binary = Some((mime.into_owned(), bytes));
        Ok(self)
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux", test))]
    fn representations<'a>(
        &'a self,
        encoded: &'a mut Vec<u8>,
    ) -> Result<Vec<(&'a str, &'a [u8])>, ClipboardError> {
        let mut representations = Vec::new();
        if let Some(text) = &self.text {
            representations.push(("text/plain", text.as_bytes()));
        }
        if let Some((mime, bytes)) = &self.binary {
            representations.push((mime.as_str(), bytes.as_slice()));
        }
        if let Some(image) = &self.image {
            let mut encoder = png::Encoder::new(&mut *encoded, image.width(), image.height());
            encoder.set_color(png::ColorType::Rgba);
            encoder
                .write_header()
                .map_err(native_error)?
                .write_image_data(image.rgba())
                .map_err(native_error)?;
            representations.push(("image/png", encoded.as_slice()));
        }
        if let Some(html) = &self.html {
            representations.push(("text/html", html.as_bytes()));
        }
        Ok(representations)
    }

    fn validate(&self) -> Result<(), ClipboardError> {
        if self.text.as_ref().is_some_and(String::is_empty)
            || self.html.as_ref().is_some_and(String::is_empty)
            || self.text.is_none()
                && self.html.is_none()
                && self.binary.is_none()
                && self.image.is_none()
        {
            return Err(ClipboardError::EmptyOffer);
        }
        if self.image.is_some()
            && self
                .binary
                .as_ref()
                .is_some_and(|(mime, _)| mime == "image/png")
        {
            return Err(ClipboardError::InvalidMime);
        }
        Ok(())
    }
}

fn candidate(format: &str) -> Result<Cow<'_, str>, ClipboardError> {
    if format.eq_ignore_ascii_case("image/*") {
        Ok(Cow::Borrowed("image/*"))
    } else {
        mime_name(format)
    }
}

#[cfg(any(not(target_os = "linux"), test))]
fn probe_formats(candidates: &[&str], mut has: impl FnMut(&str) -> bool) -> Vec<String> {
    let mut found = Vec::new();
    for name in candidates.iter().filter_map(|name| candidate(name).ok()) {
        if !found.iter().any(|f| f == &name) && has(&name) {
            found.push(name.into_owned());
        }
    }
    found
}

#[cfg(any(target_os = "linux", test))]
fn snapshot_formats<T>(
    candidates: &[&str],
    snapshot: impl FnOnce() -> Result<T, ClipboardError>,
    mut contains: impl FnMut(&T, &str) -> Result<bool, ClipboardError>,
) -> Result<Vec<String>, ClipboardError> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let names = snapshot()?;
    let mut seen = std::collections::HashSet::new();
    let mut available = Vec::new();
    for mime in candidates.iter().filter_map(|name| candidate(name).ok()) {
        if !seen.insert(mime.clone()) {
            continue;
        }
        let aliases: &[&str] = match mime.as_ref() {
            "text/plain" => &[
                "text/plain",
                "text/plain;charset=utf-8",
                "text/plain;charset=UTF-8",
                "UTF8_STRING",
                "STRING",
                "TEXT",
            ],
            "image/*" => &["image/png"],
            other => &[other],
        };
        for alias in aliases {
            if contains(&names, alias)? {
                available.push(mime.into_owned());
                break;
            }
        }
    }
    Ok(available)
}

#[cfg(any(target_os = "linux", test))]
fn wayland_plain_aliases(formats: &[(&str, &[u8])]) -> bool {
    formats
        .first()
        .is_some_and(|(mime, _)| *mime == "text/plain")
}

fn limit_text(mut text: String, limit: usize) -> String {
    if text.len() > limit {
        let end = text
            .grapheme_indices(true)
            .take_while(|(start, grapheme)| start + grapheme.len() <= limit)
            .last()
            .map_or(0, |(start, grapheme)| start + grapheme.len());
        text.truncate(end);
    }
    text
}

fn negotiate(
    preferred: &[&str],
    max_bytes: usize,
    mut read: impl FnMut(&str, usize) -> Result<ClipboardPayload, ClipboardError>,
) -> Result<ClipboardPayload, ClipboardError> {
    let formats = preferred
        .iter()
        .map(|format| candidate(format))
        .collect::<Result<Vec<_>, _>>()?;
    let mut too_large = false;
    for format in formats {
        match read(&format, max_bytes) {
            Ok(ClipboardPayload::Text(text)) => {
                return Ok(ClipboardPayload::Text(limit_text(text, max_bytes)));
            }
            Ok(payload) if payload.byte_len() <= max_bytes => return Ok(payload),
            Ok(_) | Err(ClipboardError::PayloadTooLarge) => too_large = true,
            Err(ClipboardError::ContentUnavailable | ClipboardError::Unsupported(_)) => {}
            Err(error) => return Err(error),
        }
    }
    Err(if too_large {
        ClipboardError::PayloadTooLarge
    } else {
        ClipboardError::ContentUnavailable
    })
}

/// A tightly packed, top-left-origin image with straight-alpha RGBA8 pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl ClipboardImage {
    /// Requires nonzero dimensions and a byte count that fits the native bitmap formats.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, ClipboardError> {
        let byte_len = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4));
        if width == 0 || height == 0 || byte_len.map(|len| len as usize) != Some(rgba.len()) {
            return Err(ClipboardError::InvalidImage);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }

    fn from_native(value: arboard::ImageData<'_>) -> Result<Self, ClipboardError> {
        let width = u32::try_from(value.width).map_err(|_| ClipboardError::InvalidImage)?;
        let height = u32::try_from(value.height).map_err(|_| ClipboardError::InvalidImage)?;
        Self::new(width, height, value.bytes.into_owned())
    }

    fn as_native(&self) -> arboard::ImageData<'_> {
        arboard::ImageData {
            width: self.width as usize,
            height: self.height as usize,
            bytes: Cow::Borrowed(&self.rgba),
        }
    }
}

/// Lazily opens the operating system clipboard on first use. Keep the service alive for the
/// session so X11 selections remain available when individual windows close.
#[derive(Default)]
pub struct ClipboardService {
    standard: Option<arboard::Clipboard>,
    local_offer: Option<Box<ClipboardOffer>>,
    #[cfg(target_os = "linux")]
    mime: linux::MimeClipboard,
}

impl fmt::Debug for ClipboardService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ClipboardService")
            .finish_non_exhaustive()
    }
}

impl ClipboardService {
    /// Isolate `write_offer` and `read_preferred` for headless replay. Direct system
    /// operations (including `get_text` and `set_text`) still use the OS clipboard.
    pub fn with_local_offers() -> Self {
        Self {
            local_offer: Some(Box::default()),
            ..Self::default()
        }
    }

    /// Lists available types in preference order, skipping invalid or unavailable names.
    pub fn available_formats(&mut self, candidates: &[&str]) -> Vec<String> {
        #[cfg(target_os = "linux")]
        {
            self.mime.available(candidates).unwrap_or_default()
        }
        #[cfg(not(target_os = "linux"))]
        {
            probe_formats(candidates, |mime| self.has_format(mime).unwrap_or(false))
        }
    }

    /// Probes native type metadata without requesting the clipboard payload.
    pub fn has_format(&mut self, mime: &str) -> Result<bool, ClipboardError> {
        let mime = candidate(mime)?;
        #[cfg(target_os = "linux")]
        {
            self.mime.available(&[&mime]).map(|names| !names.is_empty())
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            native_mime::has(&mime)
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            let _ = mime;
            Err(ClipboardError::Unsupported("format probing"))
        }
    }

    /// Publishes all representations together under one clipboard ownership change.
    pub fn write_offer(&mut self, offer: &ClipboardOffer) -> Result<(), ClipboardError> {
        offer.validate()?;
        if let Some(slot) = &mut self.local_offer {
            slot.as_mut().clone_from(offer);
            return Ok(());
        }
        if offer.binary.is_none() && offer.image.is_none() {
            if let Some(html) = &offer.html {
                return self.set_html(html, offer.text.as_deref());
            }
            return self.set_text(offer.text.as_deref().ok_or(ClipboardError::EmptyOffer)?);
        }
        if let Some(image) = &offer.image
            && offer.text.is_none()
            && offer.html.is_none()
            && offer.binary.is_none()
        {
            return self.set_image(image);
        }
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            let mut encoded = Vec::new();
            let representations = offer.representations(&mut encoded)?;
            #[cfg(target_os = "linux")]
            {
                self.mime.set_all(&representations)
            }
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            {
                native_mime::set_all(&representations)
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        Err(ClipboardError::Unsupported("multiple representations"))
    }

    /// Tries formats in caller preference order and retrieves at most one usable representation.
    /// `text/plain` is UTF-8 truncated at an extended grapheme boundary. HTML and image/binary
    /// payloads must fit intact. Native text and image APIs may materialize the selected item
    /// before its size can be checked. All returned payloads respect `max_bytes`.
    pub fn read_preferred(
        &mut self,
        preferred: &[&str],
        max_bytes: usize,
    ) -> Result<ClipboardPayload, ClipboardError> {
        if let Some(offer) = &self.local_offer {
            return negotiate(preferred, max_bytes, |mime, _| {
                match mime {
                    "text/plain" => offer.text.clone().map(ClipboardPayload::Text),
                    "text/html" => offer.html.clone().map(ClipboardPayload::Html),
                    "image/*" => offer.image.clone().map(ClipboardPayload::Image),
                    _ => offer
                        .binary()
                        .filter(|(name, _)| *name == mime)
                        .map(|(_, bytes)| ClipboardPayload::Binary {
                            mime: mime.to_owned(),
                            bytes: bytes.into(),
                        }),
                }
                .ok_or(ClipboardError::ContentUnavailable)
            });
        }
        negotiate(preferred, max_bytes, |mime, limit| match mime {
            "text/plain" => self.get_text().map(ClipboardPayload::Text),
            "text/html" => self.get_html().map(ClipboardPayload::Html),
            "image/*" => self.get_image_limited(limit).map(ClipboardPayload::Image),
            mime => self
                .get_mime_limited(mime, limit)
                .map(|bytes| ClipboardPayload::Binary {
                    mime: mime.to_owned(),
                    bytes,
                }),
        })
    }

    pub fn get_text_limited(&mut self, max_bytes: usize) -> Result<String, ClipboardError> {
        self.get_text().map(|text| limit_text(text, max_bytes))
    }

    pub fn get_primary_text_limited(&mut self, max_bytes: usize) -> Result<String, ClipboardError> {
        self.get_primary_text()
            .map(|text| limit_text(text, max_bytes))
    }

    pub fn get_text(&mut self) -> Result<String, ClipboardError> {
        self.standard()?.get_text().map_err(standard_error)
    }

    pub fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.standard()?.set_text(text).map_err(standard_error)
    }

    pub fn get_html(&mut self) -> Result<String, ClipboardError> {
        self.standard()?.get().html().map_err(standard_error)
    }

    /// Offers HTML with an optional plain-text alternative in the same clipboard item.
    pub fn set_html(&mut self, html: &str, plain_text: Option<&str>) -> Result<(), ClipboardError> {
        #[cfg(target_os = "linux")]
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            let mut formats = Vec::new();
            if let Some(text) = plain_text {
                formats.push(("text/plain", text.as_bytes()));
            }
            formats.push(("text/html", html.as_bytes()));
            return self.mime.set_all(&formats);
        }
        self.standard()?
            .set_html(html, plain_text)
            .map_err(standard_error)
    }

    pub fn get_image(&mut self) -> Result<ClipboardImage, ClipboardError> {
        self.get_image_limited(usize::MAX)
    }

    fn get_image_limited(&mut self, limit: usize) -> Result<ClipboardImage, ClipboardError> {
        #[cfg(target_os = "macos")]
        if let Some(image) = pasteboard_png(limit, |name| native_mime::get(name, usize::MAX))? {
            return Ok(image);
        }
        // arboard reads public.tiff on macOS.
        let image = self.standard()?.get_image().map_err(standard_error)?;
        if image.bytes.len() > limit {
            return Err(ClipboardError::PayloadTooLarge);
        }
        ClipboardImage::from_native(image)
    }

    pub fn set_image(&mut self, image: &ClipboardImage) -> Result<(), ClipboardError> {
        self.standard()?
            .set_image(image.as_native())
            .map_err(standard_error)
    }

    /// Reads a binary format using its lowercase, parameter-free MIME type as the native name.
    pub fn get_mime(&mut self, mime: &str) -> Result<Vec<u8>, ClipboardError> {
        self.get_mime_limited(mime, usize::MAX)
    }

    pub fn get_mime_limited(
        &mut self,
        mime: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ClipboardError> {
        let mime = mime_name(mime)?;
        #[cfg(target_os = "linux")]
        {
            self.mime.get(&mime, max_bytes)
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            native_mime::get(&mime, max_bytes)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = (mime, max_bytes);
            Err(ClipboardError::Unsupported("custom MIME"))
        }
    }

    /// Replaces the standard clipboard with the bytes of one named binary format.
    pub fn set_mime(&mut self, mime: &str, bytes: &[u8]) -> Result<(), ClipboardError> {
        let mime = mime_name(mime)?;
        #[cfg(target_os = "linux")]
        {
            self.mime.set(&mime, bytes)
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            native_mime::set(&mime, bytes)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = (mime, bytes);
            Err(ClipboardError::Unsupported("custom MIME"))
        }
    }

    /// Reads text from the Linux primary selection.
    pub fn get_primary_text(&mut self) -> Result<String, ClipboardError> {
        #[cfg(target_os = "linux")]
        {
            use arboard::{GetExtLinux, LinuxClipboardKind};
            self.standard()?
                .get()
                .clipboard(LinuxClipboardKind::Primary)
                .text()
                .map_err(standard_error)
        }
        #[cfg(not(target_os = "linux"))]
        Err(ClipboardError::Unsupported("primary selection"))
    }

    /// Offers text on the Linux primary selection independently of the standard clipboard.
    pub fn set_primary_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        #[cfg(target_os = "linux")]
        {
            use arboard::{LinuxClipboardKind, SetExtLinux};
            self.standard()?
                .set()
                .clipboard(LinuxClipboardKind::Primary)
                .text(text)
                .map_err(standard_error)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = text;
            Err(ClipboardError::Unsupported("primary selection"))
        }
    }

    fn standard(&mut self) -> Result<&mut arboard::Clipboard, ClipboardError> {
        match &mut self.standard {
            Some(clipboard) => Ok(clipboard),
            empty => {
                #[cfg(target_os = "linux")]
                if !linux::has_display() {
                    return Err(ClipboardError::Unsupported("native clipboard"));
                }
                Ok(empty.insert(arboard::Clipboard::new().map_err(standard_error)?))
            }
        }
    }
}

fn standard_error(error: arboard::Error) -> ClipboardError {
    match error {
        arboard::Error::ContentNotAvailable => ClipboardError::ContentUnavailable,
        arboard::Error::ClipboardNotSupported => ClipboardError::Unsupported("clipboard selection"),
        error => native_error(error),
    }
}

fn native_error(error: impl fmt::Display) -> ClipboardError {
    ClipboardError::Native(error.to_string())
}

fn mime_name(value: &str) -> Result<Cow<'_, str>, ClipboardError> {
    fn label(value: &str) -> bool {
        value.len() <= MIME_LABEL_MAX
            && value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&byte))
    }

    match value.split_once('/') {
        Some((kind, subtype)) if label(kind) && label(subtype) => {
            Ok(if value.bytes().any(|byte| byte.is_ascii_uppercase()) {
                Cow::Owned(value.to_ascii_lowercase())
            } else {
                Cow::Borrowed(value)
            })
        }
        _ => Err(ClipboardError::InvalidMime),
    }
}

#[cfg(any(target_os = "macos", test))]
const IMAGE_TYPES: [&str; 2] = ["public.png", "public.tiff"];

#[cfg(any(target_os = "macos", test))]
fn pasteboard_png(
    limit: usize,
    read: impl FnOnce(&str) -> Result<Vec<u8>, ClipboardError>,
) -> Result<Option<ClipboardImage>, ClipboardError> {
    let [png, _tiff] = IMAGE_TYPES;
    match read(png).and_then(|bytes| decode_png(&bytes, limit)) {
        Ok(image) => Ok(Some(image)),
        Err(ClipboardError::InvalidImage | ClipboardError::ContentUnavailable) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "macos", test))]
fn decode_png(bytes: &[u8], limit: usize) -> Result<ClipboardImage, ClipboardError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|_| ClipboardError::InvalidImage)?;
    let (width, height) = reader.info().size();
    let len = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or(ClipboardError::PayloadTooLarge)? as usize;
    if len > limit {
        return Err(ClipboardError::PayloadTooLarge);
    }
    let mut pixels = vec![0; len];
    let frame = reader
        .next_frame(&mut pixels)
        .map_err(|_| ClipboardError::InvalidImage)?;
    if (frame.width, frame.height) != (width, height) || frame.bit_depth != png::BitDepth::Eight {
        return Err(ClipboardError::InvalidImage);
    }
    // Expand backwards in the same allocation so the RGBA budget also caps the output buffer.
    let channels = frame.color_type.samples();
    for i in (0..len / 4).rev() {
        let pixel = &pixels[i * channels..][..channels];
        let rgba = match pixel {
            [gray] => [*gray, *gray, *gray, 255],
            [gray, a] => [*gray, *gray, *gray, *a],
            [r, g, b] => [*r, *g, *b, 255],
            [_, _, _, _] => break,
            _ => return Err(ClipboardError::InvalidImage),
        };
        pixels[i * 4..][..4].copy_from_slice(&rgba);
    }
    ClipboardImage::new(width, height, pixels)
}

#[cfg(target_os = "macos")]
mod native_mime {
    use super::IMAGE_TYPES;
    use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
    use objc2_foundation::{NSArray, NSData, NSString};

    use super::{ClipboardError, native_error};

    pub(super) fn get(mime: &str, limit: usize) -> Result<Vec<u8>, ClipboardError> {
        autoreleasepool(|_| {
            let data = NSPasteboard::generalPasteboard()
                .dataForType(&NSString::from_str(mime))
                .ok_or(ClipboardError::ContentUnavailable)?;
            if data.length() > limit {
                return Err(ClipboardError::PayloadTooLarge);
            }
            Ok(data.to_vec())
        })
    }

    pub(super) fn set(mime: &str, bytes: &[u8]) -> Result<(), ClipboardError> {
        set_all(&[(mime, bytes)])
    }

    pub(super) fn has(mime: &str) -> Result<bool, ClipboardError> {
        autoreleasepool(|_| {
            let Some(types) = NSPasteboard::generalPasteboard().types() else {
                return Ok(false);
            };
            let contains = |name| types.containsObject(&NSString::from_str(name));
            Ok(match mime {
                "text/plain" => contains("public.utf8-plain-text"),
                "text/html" => contains("public.html"),
                "image/*" => IMAGE_TYPES.into_iter().any(contains),
                other => contains(other),
            })
        })
    }

    pub(super) fn set_all(formats: &[(&str, &[u8])]) -> Result<(), ClipboardError> {
        autoreleasepool(|_| {
            let item = NSPasteboardItem::new();
            for &(mime, bytes) in formats {
                let name = match mime {
                    "text/plain" => "public.utf8-plain-text",
                    "text/html" => "public.html",
                    "image/png" => IMAGE_TYPES[0],
                    other => other,
                };
                let data = NSData::with_bytes(bytes);
                if !item.setData_forType(&data, &NSString::from_str(mime))
                    || name != mime && !item.setData_forType(&data, &NSString::from_str(name))
                {
                    return Err(native_error("NSPasteboardItem rejected the representation"));
                }
            }
            let items = NSArray::from_retained_slice(&[ProtocolObject::from_retained(item)]);
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            if board.writeObjects(&items) {
                Ok(())
            } else {
                Err(native_error("NSPasteboard rejected the item"))
            }
        })
    }
}

#[cfg(any(target_os = "windows", test))]
mod windows_mime {
    use std::num::NonZeroUsize;

    use super::ClipboardError;

    // One custom label and optional PNG plus their lengths fit in 512 padded bytes.
    const LENGTH_RECORD_MAX: usize =
        (size_of::<u64>() + 2 * super::MIME_LABEL_MAX + 1).next_power_of_two();
    pub(super) const PAYLOAD_PADDING_MAX: usize = 4096;

    pub(super) fn registration_name(name: &str) -> std::borrow::Cow<'_, str> {
        if name.len() == 52 {
            std::borrow::Cow::Owned(format!("{name}\0"))
        } else {
            std::borrow::Cow::Borrowed(name)
        }
    }

    pub(super) fn length_record(mime: &str, len: usize) -> Vec<u8> {
        // Each representation carries a byte-counted MIME label and logical size.
        let mut record = vec![mime.len() as u8];
        record.extend_from_slice(&(len as u64).to_le_bytes());
        record.extend_from_slice(mime.as_bytes());
        record
    }

    pub(super) fn read_padding_record(
        mime: &str,
        size: Option<NonZeroUsize>,
        read: impl FnOnce(&mut [u8]) -> Result<usize, ClipboardError>,
    ) -> Result<Option<usize>, ClipboardError> {
        let Some(size) = size.filter(|size| size.get() <= LENGTH_RECORD_MAX) else {
            return Ok(None);
        };
        let mut record = [0; LENGTH_RECORD_MAX];
        let record = &mut record[..size.get()];
        if read(record)? != record.len() {
            return Ok(None);
        }
        Ok(logical_size(mime, record))
    }

    fn logical_size(mime: &str, record: &[u8]) -> Option<usize> {
        let mut rest = record;
        let mut found = None;
        while let Some((&size, bytes)) = rest.split_first() {
            if size == 0 {
                return bytes.iter().all(|&b| b == 0).then_some(found).flatten();
            }
            let (len, labels) = bytes.split_first_chunk::<8>()?;
            let (name, tail) = labels.split_at_checked(size as usize)?;
            if name.eq_ignore_ascii_case(mime.as_bytes()) {
                if found.is_some() {
                    return None;
                }
                found = Some(usize::try_from(u64::from_le_bytes(*len)).ok()?);
            }
            rest = tail;
        }
        found
    }

    pub(super) fn read_payload(
        native_size: usize,
        logical_size: Option<usize>,
        limit: usize,
        read: impl FnOnce(&mut [u8]) -> Result<usize, ClipboardError>,
    ) -> Result<Vec<u8>, ClipboardError> {
        let logical_size = logical_size.filter(|&len| {
            native_size
                .checked_sub(len)
                .is_some_and(|padding| padding <= PAYLOAD_PADDING_MAX)
        });
        if native_size > limit && logical_size.is_none_or(|len| len > limit) {
            return Err(ClipboardError::PayloadTooLarge);
        }
        let mut bytes = vec![0; native_size];
        if read(&mut bytes)? != native_size {
            return Err(ClipboardError::ContentUnavailable);
        }
        if let Some(len) = logical_size
            && bytes[len..].iter().all(|&byte| byte == 0)
        {
            bytes.truncate(len);
        }
        if bytes.len() > limit {
            return Err(ClipboardError::PayloadTooLarge);
        }
        Ok(bytes)
    }
}

#[cfg(target_os = "windows")]
mod native_mime {
    use clipboard_win::{Clipboard, is_format_avail, raw, register_format};
    use winsafe::HWND;

    use super::{ClipboardError, native_error, windows_mime};

    const LENGTH_FORMAT: &str = "Fret Clipboard MIME Length v2";

    fn format_id(name: &str) -> Result<u32, ClipboardError> {
        register_format(&windows_mime::registration_name(name))
            .map(std::num::NonZeroU32::get)
            .ok_or_else(|| native_error("RegisterClipboardFormat failed"))
    }

    pub(super) fn get(mime: &str, limit: usize) -> Result<Vec<u8>, ClipboardError> {
        let _opened = Clipboard::new_attempts(10).map_err(native_error)?;
        let format = clipboard_win::EnumFormats::new()
            .filter_map(|id| raw::format_name_big(id).map(|name| (id, name)))
            .find_map(|(id, name)| name.eq_ignore_ascii_case(mime).then_some(id))
            .ok_or(ClipboardError::ContentUnavailable)?;
        let logical_size =
            match register_format(LENGTH_FORMAT).filter(|id| is_format_avail(id.get())) {
                Some(length) => {
                    windows_mime::read_padding_record(mime, raw::size(length.get()), |out| {
                        raw::get(length.get(), out).map_err(native_error)
                    })?
                }
                None => None,
            };
        let native_size = raw::size(format).ok_or(ClipboardError::ContentUnavailable)?;
        windows_mime::read_payload(native_size.get(), logical_size, limit, |out| {
            raw::get(format, out).map_err(native_error)
        })
    }

    pub(super) fn set(mime: &str, bytes: &[u8]) -> Result<(), ClipboardError> {
        publish(&[(mime, bytes)], false)
    }

    pub(super) fn has(mime: &str) -> Result<bool, ClipboardError> {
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

    pub(super) fn set_all(formats: &[(&str, &[u8])]) -> Result<(), ClipboardError> {
        publish(formats, true)
    }

    fn publish(formats: &[(&str, &[u8])], standard: bool) -> Result<(), ClipboardError> {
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
}

#[cfg(any(target_os = "linux", test))]
mod x11_selection {
    use crate::worker::lock_recover;
    use std::{
        collections::VecDeque,
        sync::{Arc, Condvar, Mutex},
        time::{Duration, Instant},
    };

    pub(super) struct Offer {
        pub(super) target: u32,
        pub(super) bytes: Vec<u8>,
    }

    type Formats = Arc<[Arc<Offer>]>;

    struct OfferGeneration {
        sequence: u64,
        offer: Formats,
    }

    #[derive(Default)]
    struct OfferState {
        active: Option<OfferGeneration>,
        pending: Option<OfferGeneration>,
        clear_pending: bool,
    }

    #[derive(Default)]
    pub(super) struct PublishedOffer {
        state: Mutex<OfferState>,
        settled: Condvar,
    }

    // Ownership checks run without the mutex. Unwinding there must also wake
    // requests waiting for the in-flight generation, even without poisoning.
    struct PendingClaim<'a>(&'a PublishedOffer);

    impl Drop for PendingClaim<'_> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                self.0.cancel();
            }
        }
    }

    impl PublishedOffer {
        pub(super) fn cancel(&self) {
            *lock_recover(&self.state) = OfferState::default();
            self.settled.notify_all();
        }

        pub(super) fn claim<E, Check: FnOnce() -> Result<(), E>>(
            &self,
            next: Formats,
            start_claim: impl FnOnce() -> Result<(u64, Check), E>,
            mut owns_selection: impl FnMut() -> Result<bool, E>,
        ) -> Result<bool, E> {
            let check = {
                let mut state = lock_recover(&self.state);
                // Register the SetSelectionOwner sequence before the worker can see its events.
                let (sequence, check) = start_claim()?;
                state.pending = Some(OfferGeneration {
                    sequence,
                    offer: next,
                });
                check
            };
            let _pending = PendingClaim(self);
            let claimed = check().and_then(|()| owns_selection());
            let mut rechecked = None;
            loop {
                let mut state = lock_recover(&self.state);
                if std::mem::take(&mut state.clear_pending) {
                    // A clear can arrive after the ownership reply.
                    drop(state);
                    rechecked = Some(owns_selection());
                    continue;
                }
                let lost = rechecked
                    .as_ref()
                    .is_some_and(|result| !matches!(result, Ok(true)));
                let result = claimed.and_then(|initial| rechecked.unwrap_or(Ok(initial)));
                let pending = state.pending.take();
                match &result {
                    Ok(true) => state.active = pending,
                    Ok(false) => state.active = None,
                    Err(_) if lost => state.active = None,
                    Err(_) => {}
                }
                self.settled.notify_all();
                return result;
            }
        }

        pub(super) fn clear(&self, lost_selection: impl FnOnce() -> bool) {
            let cleared = {
                let mut state = lock_recover(&self.state);
                if state.pending.is_some() {
                    state.clear_pending = true;
                    None
                } else {
                    state.active.as_ref().map(|active| active.sequence)
                }
            };
            if let Some(cleared) = cleared
                && lost_selection()
            {
                let mut state = lock_recover(&self.state);
                if state.pending.is_some() {
                    state.clear_pending = true;
                } else if state
                    .active
                    .as_ref()
                    .is_some_and(|current| current.sequence == cleared)
                {
                    state.active = None;
                }
            }
        }

        pub(super) fn for_request(&self, sequence: u64) -> Option<Formats> {
            // A request for the in-flight generation can arrive before ownership is confirmed.
            let state = self
                .settled
                .wait_while(lock_recover(&self.state), |state| {
                    state
                        .pending
                        .as_ref()
                        .is_some_and(|pending| sequence >= pending.sequence)
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let active = state.active.as_ref()?;
            (sequence >= active.sequence).then(|| Arc::clone(&active.offer))
        }
    }

    #[test]
    fn poisoned_offer_can_still_publish_serve_and_clear() {
        let published = PublishedOffer::default();
        let offer: Formats = Arc::from([Arc::new(Offer {
            target: 1,
            bytes: vec![42],
        })]);
        let publish = || {
            published.claim(
                Arc::clone(&offer),
                || Ok((1, || Ok::<(), ()>(()))),
                || Ok(true),
            )
        };
        assert_eq!(publish(), Ok(true));
        let panic = std::panic::catch_unwind(|| {
            let _state = published.state.lock().unwrap();
            panic!("simulated backend failure");
        });
        assert!(panic.is_err() && published.state.is_poisoned());
        assert!(Arc::ptr_eq(&published.for_request(1).unwrap(), &offer));
        published.clear(|| true);
        assert!(published.for_request(1).is_none());
        assert_eq!(publish(), Ok(true));
        assert!(Arc::ptr_eq(&published.for_request(1).unwrap(), &offer));
    }

    #[test]
    fn panicking_ownership_check_releases_pending_requests() {
        let published = PublishedOffer::default();
        let panic = std::panic::catch_unwind(|| {
            let _ = published.claim(
                Arc::from([Arc::new(Offer {
                    target: 1,
                    bytes: vec![42],
                })]),
                || Ok((1, || Ok::<(), ()>(()))),
                || panic!("ownership check failed"),
            );
        });
        assert!(panic.is_err());
        assert!(lock_recover(&published.state).pending.is_none());
        assert!(published.for_request(1).is_none());
    }

    #[test]
    fn selection_clear_during_claim_rechecks_the_owner_before_finalizing() {
        for still_owns_selection in [false, true] {
            let published = PublishedOffer::default();
            let next: Formats = Arc::from([Arc::new(Offer {
                target: 1,
                bytes: vec![42],
            })]);
            let mut queries = 0;
            let claimed = published
                .claim(
                    Arc::clone(&next),
                    || Ok((1, || Ok::<(), ()>(()))),
                    || {
                        assert!(published.state.try_lock().unwrap().pending.is_some());
                        queries += 1;
                        match queries {
                            1 => {
                                // Model the service receiving a clear just after the ownership reply.
                                published.clear(|| panic!("claiming thread verifies ownership"));
                                Ok(true)
                            }
                            2 => Ok(still_owns_selection),
                            _ => panic!("unexpected ownership query"),
                        }
                    },
                )
                .unwrap();
            assert_eq!(queries, 2);
            assert_eq!(claimed, still_owns_selection);
            let active = published.for_request(1);
            assert_eq!(active.is_some(), still_owns_selection);
            if let Some(active) = active {
                assert!(Arc::ptr_eq(&active, &next));
            }
            let state = published.state.lock().unwrap();
            assert!(state.pending.is_none() && !state.clear_pending);
        }
    }

    #[test]
    fn clipboard_requests_keep_their_generation_across_claim_commit_and_rollback() {
        for succeeds in [false, true] {
            let published = PublishedOffer::default();
            let original: Formats = Arc::from([Arc::new(Offer {
                target: 1,
                bytes: vec![11],
            })]);
            let replacement: Formats = Arc::from([Arc::new(Offer {
                target: 1,
                bytes: vec![22],
            })]);
            assert!(
                published
                    .claim(
                        Arc::clone(&original),
                        || Ok((10, || Ok::<(), ()>(()))),
                        || Ok(true)
                    )
                    .unwrap()
            );

            let result = published.claim(
                Arc::clone(&replacement),
                || {
                    Ok((20, || {
                        let queued_request = published.for_request(19).unwrap();
                        assert!(Arc::ptr_eq(&queued_request, &original));
                        succeeds.then_some(()).ok_or(())
                    }))
                },
                || Ok(true),
            );
            if succeeds {
                assert_eq!(result, Ok(true));
                assert!(published.for_request(19).is_none());
                assert!(Arc::ptr_eq(
                    &published.for_request(20).unwrap(),
                    &replacement
                ));
            } else {
                assert_eq!(result, Err(()));
                assert!(Arc::ptr_eq(&published.for_request(19).unwrap(), &original));
                assert!(Arc::ptr_eq(&published.for_request(20).unwrap(), &original));
            }
        }
    }

    pub(super) struct Transfer {
        pub(super) offer: Arc<Offer>,
        sent: usize,
        pub(super) last_progress: Instant,
    }

    impl Transfer {
        pub(super) fn next_chunk(&mut self, size: usize) -> &[u8] {
            let start = self.sent;
            self.sent = start.saturating_add(size).min(self.offer.bytes.len());
            &self.offer.bytes[start..self.sent]
        }
    }

    const MAX_INCR_TRANSFERS: usize = 16;
    pub(super) type Transfers = VecDeque<((u32, u32), Transfer)>;
    const INCR_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

    pub(super) fn reap_transfers(
        transfers: &mut Transfers,
        now: Instant,
        mut stop_watching: impl FnMut(&Transfers, u32),
    ) {
        let mut index = 0;
        while let Some(&((window, _), ref transfer)) = transfers.get(index) {
            if now.duration_since(transfer.last_progress) >= INCR_IDLE_TIMEOUT {
                transfers.remove(index);
                stop_watching(transfers, window);
            } else {
                index += 1;
            }
        }
    }

    pub(super) fn admit_transfer(
        transfers: &mut Transfers,
        key: (u32, u32),
        offer: Arc<Offer>,
        now: Instant,
        start: impl FnOnce(&Transfers, &Offer) -> bool,
    ) -> bool {
        if transfers.len() >= MAX_INCR_TRANSFERS || !start(transfers, &offer) {
            return false;
        }
        transfers.push_back((
            key,
            Transfer {
                offer,
                sent: 0,
                last_progress: now,
            },
        ));
        true
    }

    #[test]
    fn incr_rejects_the_seventeenth_request_until_an_existing_transfer_is_idle() {
        let now = Instant::now();
        let mut transfers = Transfers::new();
        let offer = Arc::new(Offer {
            target: 1,
            bytes: vec![1, 2, 3, 4],
        });
        for window in 1..=16 {
            assert!(admit_transfer(
                &mut transfers,
                (window, 1),
                Arc::clone(&offer),
                now,
                |_, _| true
            ));
        }
        let progress = now + INCR_IDLE_TIMEOUT / 2;
        for (_, transfer) in &mut transfers {
            assert_eq!(transfer.offer.target, 1);
            assert_eq!(transfer.next_chunk(2), [1, 2]);
            transfer.last_progress = progress;
        }
        let later = now + INCR_IDLE_TIMEOUT;
        reap_transfers(&mut transfers, later, |_, _| {
            panic!("active transfer retired")
        });
        let accepted = admit_transfer(
            &mut transfers,
            (17, 1),
            Arc::clone(&offer),
            later,
            |_, _| panic!("a full queue must reject before touching the requestor's property"),
        );
        assert!(!accepted);
        assert_eq!(transfers.len(), 16);
        let (key, transfer) = transfers.front_mut().unwrap();
        assert_eq!(*key, (1, 1));
        assert_eq!(transfer.next_chunk(2), [3, 4]);
        assert!(transfer.next_chunk(2).is_empty());

        transfers[1].1.last_progress = now;
        let mut retired = Vec::new();
        reap_transfers(&mut transfers, later, |_, window| retired.push(window));
        assert_eq!(retired, [2]);
        assert!(admit_transfer(
            &mut transfers,
            (17, 1),
            offer,
            later,
            |_, _| true
        ));
        assert_eq!(transfers.len(), 16);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        env,
        io::Read,
        net::Shutdown,
        os::{fd::AsFd, unix::net::UnixStream},
        sync::Arc,
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    use wl_clipboard_rs::{copy, paste, utils};
    use x11rb::{
        COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE,
        connection::{Connection, RequestConnection},
        errors::ReplyError,
        protocol::{
            Event,
            xproto::{
                Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux,
                EventMask, PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
                SelectionRequestEvent, Window, WindowClass,
            },
        },
        rust_connection::RustConnection,
        wrapper::ConnectionExt as _,
    };

    use super::{
        ClipboardError, native_error,
        x11_selection::{Offer, PublishedOffer, Transfers, admit_transfer, reap_transfers},
    };

    pub(super) fn has_display() -> bool {
        env::var_os("WAYLAND_DISPLAY").is_some() || env::var_os("DISPLAY").is_some()
    }

    #[derive(Default)]
    pub(super) struct MimeClipboard(Option<Backend>);

    enum Backend {
        Wayland,
        X11(Box<X11Clipboard>),
    }

    impl MimeClipboard {
        fn backend(&mut self) -> Result<&mut Backend, ClipboardError> {
            match &mut self.0 {
                Some(backend) => Ok(backend),
                empty => Ok(empty.insert(Backend::open()?)),
            }
        }

        pub(super) fn get(&mut self, mime: &str, limit: usize) -> Result<Vec<u8>, ClipboardError> {
            match self.backend()? {
                Backend::X11(clipboard) => {
                    clipboard.reap_writer();
                    read_x11(&clipboard.reader, mime, limit)
                }
                Backend::Wayland => {
                    let (pipe, _) = paste::get_contents(
                        paste::ClipboardType::Regular,
                        paste::Seat::Unspecified,
                        paste::MimeType::Specific(mime),
                    )
                    .map_err(|error| match error {
                        paste::Error::ClipboardEmpty | paste::Error::NoMimeType => {
                            ClipboardError::ContentUnavailable
                        }
                        paste::Error::MissingProtocol { .. } => {
                            ClipboardError::Unsupported("Wayland data control")
                        }
                        error => native_error(error),
                    })?;
                    let mut bytes = Vec::new();
                    pipe.take((limit as u64).saturating_add(1))
                        .read_to_end(&mut bytes)
                        .map_err(native_error)?;
                    if bytes.len() > limit {
                        return Err(ClipboardError::PayloadTooLarge);
                    }
                    Ok(bytes)
                }
            }
        }

        pub(super) fn set(&mut self, mime: &str, bytes: &[u8]) -> Result<(), ClipboardError> {
            self.set_all(&[(mime, bytes)])
        }

        pub(super) fn available(
            &mut self,
            candidates: &[&str],
        ) -> Result<Vec<String>, ClipboardError> {
            match self.backend()? {
                Backend::Wayland => super::snapshot_formats(
                    candidates,
                    || match paste::get_mime_types(
                        paste::ClipboardType::Regular,
                        paste::Seat::Unspecified,
                    ) {
                        Ok(names) => Ok(names),
                        Err(paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => {
                            Ok(Default::default())
                        }
                        Err(error) => Err(native_error(error)),
                    },
                    |names, name| Ok(names.contains(name)),
                ),
                Backend::X11(clipboard) => super::snapshot_formats(
                    candidates,
                    || match read_x11(&clipboard.reader, "TARGETS", 64 * 1024) {
                        Ok(data) => Ok(data
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .copied()
                            .map(u32::from_ne_bytes)
                            .collect::<std::collections::HashSet<_>>()),
                        Err(ClipboardError::ContentUnavailable) => Ok(Default::default()),
                        Err(error) => Err(error),
                    },
                    |targets, name| {
                        let id = atom(&clipboard.reader.connection, true, name)?;
                        Ok(id != NONE && targets.contains(&id))
                    },
                ),
            }
        }

        pub(super) fn set_all(&mut self, formats: &[(&str, &[u8])]) -> Result<(), ClipboardError> {
            match self.backend()? {
                Backend::X11(clipboard) => clipboard.write(formats),
                Backend::Wayland => {
                    let mut options = copy::Options::new();
                    options.omit_additional_text_mime_types(!super::wayland_plain_aliases(formats));
                    options
                        .copy_multi(
                            formats
                                .iter()
                                .map(|&(name, bytes)| copy::MimeSource {
                                    source: copy::Source::Bytes(bytes.into()),
                                    mime_type: copy::MimeType::Specific(name.to_owned()),
                                })
                                .collect(),
                        )
                        .map_err(|error| match error {
                            copy::Error::MissingProtocol { .. } => {
                                ClipboardError::Unsupported("Wayland data control")
                            }
                            error => native_error(error),
                        })
                }
            }
        }
    }

    impl Backend {
        fn open() -> Result<Self, ClipboardError> {
            if env::var_os("WAYLAND_DISPLAY").is_some() {
                match utils::is_primary_selection_supported() {
                    Ok(_) => return Ok(Self::Wayland),
                    Err(_) if env::var_os("DISPLAY").is_some() => {}
                    Err(utils::PrimarySelectionCheckError::MissingProtocol) => {
                        return Err(ClipboardError::Unsupported("Wayland data control"));
                    }
                    Err(error) => return Err(native_error(error)),
                }
            }
            if env::var_os("DISPLAY").is_some() {
                Ok(Self::X11(Box::new(X11Clipboard {
                    reader: X11Window::open()?,
                    writer: None,
                })))
            } else {
                Err(ClipboardError::Unsupported("custom MIME"))
            }
        }
    }

    struct X11Window {
        connection: RustConnection,
        window: Window,
        clipboard: Atom,
    }

    impl X11Window {
        fn open() -> Result<Self, ClipboardError> {
            let (connection, screen) = x11rb::connect(None).map_err(native_error)?;
            let root = connection
                .setup()
                .roots
                .get(screen)
                .ok_or_else(|| native_error("missing X11 screen"))?
                .root;
            let window = connection.generate_id().map_err(native_error)?;
            connection
                .create_window(
                    COPY_DEPTH_FROM_PARENT,
                    window,
                    root,
                    0,
                    0,
                    1,
                    1,
                    0,
                    WindowClass::INPUT_ONLY,
                    0,
                    &CreateWindowAux::new()
                        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE),
                )
                .map_err(native_error)?
                .check()
                .map_err(native_error)?;
            let clipboard = atom(&connection, false, "CLIPBOARD")?;
            Ok(Self {
                connection,
                window,
                clipboard,
            })
        }
    }

    struct X11Clipboard {
        reader: X11Window,
        writer: Option<X11Writer>,
    }

    impl X11Clipboard {
        fn reap_writer(&mut self) {
            if self
                .writer
                .as_ref()
                .is_some_and(|writer| writer.worker.as_ref().is_some_and(JoinHandle::is_finished))
            {
                self.writer = None;
            }
        }

        fn write(&mut self, formats: &[(&str, &[u8])]) -> Result<(), ClipboardError> {
            for (_, bytes) in formats {
                u32::try_from(bytes.len()).map_err(|_| ClipboardError::PayloadTooLarge)?;
            }
            self.reap_writer();
            let result = match &mut self.writer {
                Some(writer) => writer,
                empty => empty.insert(X11Writer::open()?),
            }
            .write(formats);
            match result {
                Ok(true) => Ok(()),
                Ok(false) => Err(native_error("X11 clipboard owner changed while writing")),
                Err(error) => {
                    if matches!(error, ReplyError::ConnectionError(_)) {
                        self.writer = None;
                    }
                    Err(native_error(error))
                }
            }
        }
    }

    struct X11Writer {
        owner: Arc<X11Window>,
        offer: Arc<PublishedOffer>,
        wake: UnixStream,
        worker: Option<JoinHandle<()>>,
    }

    impl X11Writer {
        fn open() -> Result<Self, ClipboardError> {
            let owner = Arc::new(X11Window::open()?);
            let targets = atom(&owner.connection, false, "TARGETS")?;
            let incr = atom(&owner.connection, false, "INCR")?;
            // The duplicate uses shutdown(2) for both UNIX and TCP displays. It
            // can wake even a worker blocked in a protocol round trip.
            let wake = UnixStream::from(
                owner
                    .connection
                    .stream()
                    .as_fd()
                    .try_clone_to_owned()
                    .map_err(native_error)?,
            );
            let offer = Arc::new(PublishedOffer::default());
            let (worker, served) = (Arc::clone(&owner), Arc::clone(&offer));
            let worker = thread::Builder::new()
                .name("fret-clipboard-x11".into())
                .spawn(move || serve_x11(&worker, &served, targets, incr))
                .map_err(native_error)?;
            Ok(Self {
                owner,
                offer,
                wake,
                worker: Some(worker),
            })
        }

        fn write(&mut self, formats: &[(&str, &[u8])]) -> Result<bool, ReplyError> {
            let owner = &self.owner;
            let connection = &owner.connection;
            let mut next = Vec::new();
            for &(mime, bytes) in formats {
                let target = connection
                    .intern_atom(false, mime.as_bytes())?
                    .reply()?
                    .atom;
                next.push(Arc::new(Offer {
                    target,
                    bytes: bytes.to_vec(),
                }));
            }
            self.offer.claim(
                next.into(),
                || {
                    let request = connection.set_selection_owner(
                        owner.window,
                        owner.clipboard,
                        CURRENT_TIME,
                    )?;
                    Ok((request.sequence_number(), || request.check()))
                },
                || {
                    Ok(connection
                        .get_selection_owner(owner.clipboard)?
                        .reply()?
                        .owner
                        == owner.window)
                },
            )
        }
    }

    impl Drop for X11Writer {
        fn drop(&mut self) {
            // Disconnect wakes pending X11 reads and writes and releases this
            // connection's owner window and event subscriptions on the server.
            let _ = self.wake.shutdown(Shutdown::Both);
            self.offer.cancel();
            if let Some(worker) = self.worker.take() {
                crate::worker::join_worker(worker);
            }
        }
    }

    fn atom(
        connection: &RustConnection,
        existing: bool,
        name: &str,
    ) -> Result<Atom, ClipboardError> {
        Ok(connection
            .intern_atom(existing, name.as_bytes())
            .map_err(native_error)?
            .reply()
            .map_err(native_error)?
            .atom)
    }

    fn selection_owner(context: &X11Window) -> Result<Window, ClipboardError> {
        Ok(context
            .connection
            .get_selection_owner(context.clipboard)
            .map_err(native_error)?
            .reply()
            .map_err(native_error)?
            .owner)
    }

    fn serve_x11(owner: &X11Window, published: &PublishedOffer, targets: Atom, incr: Atom) {
        let connection = &owner.connection;
        let max_chunk = connection.maximum_request_bytes().saturating_sub(32);
        let mut transfers = Transfers::new();
        while let Ok((event, sequence)) = connection.wait_for_event_with_sequence() {
            match event {
                Event::SelectionRequest(event)
                    if event.owner == owner.window
                        && event.selection == owner.clipboard
                        && event.requestor != owner.window =>
                {
                    reap_transfers(&mut transfers, Instant::now(), |transfers, window| {
                        stop_watching_transfer(connection, transfers, window);
                    });
                    let property = if event.property == NONE {
                        event.target
                    } else {
                        event.property
                    };
                    let offer = published.for_request(sequence);
                    let accepted = offer.is_some_and(|offer| {
                        let key = (event.requestor, property);
                        if transfers.iter().any(|(active, _)| *active == key) {
                            return false;
                        }
                        if event.target == targets {
                            let atoms: Vec<_> = std::iter::once(targets)
                                .chain(offer.iter().map(|part| part.target))
                                .collect();
                            return connection
                                .change_property32(
                                    PropMode::REPLACE,
                                    event.requestor,
                                    property,
                                    AtomEnum::ATOM,
                                    &atoms,
                                )
                                .is_ok_and(|request| request.check().is_ok());
                        }
                        let Some(offer) = offer
                            .iter()
                            .find(|part| part.target == event.target)
                            .cloned()
                        else {
                            return false;
                        };
                        if offer.bytes.len() <= max_chunk {
                            return send_chunk(connection, key, offer.target, &offer.bytes);
                        }
                        admit_transfer(
                            &mut transfers,
                            key,
                            offer,
                            Instant::now(),
                            |transfers, offer| {
                                start_transfer(connection, transfers, key, incr, offer)
                            },
                        )
                    });
                    notify_x11(connection, event, if accepted { property } else { NONE });
                }
                Event::PropertyNotify(event) if event.state == Property::DELETE => {
                    let key = (event.window, event.atom);
                    if let Some(index) = transfers.iter().position(|(active, _)| *active == key) {
                        let transfer = &mut transfers[index].1;
                        let target = transfer.offer.target;
                        let chunk = transfer.next_chunk(max_chunk);
                        if !send_chunk(connection, key, target, chunk) || chunk.is_empty() {
                            transfers.remove(index);
                            stop_watching_transfer(connection, &transfers, event.window);
                        } else {
                            transfer.last_progress = Instant::now();
                        }
                    }
                }
                Event::SelectionClear(event) if event.selection == owner.clipboard => {
                    published.clear(|| {
                        selection_owner(owner).is_ok_and(|current| current != owner.window)
                    });
                }
                Event::DestroyNotify(event) if event.window == owner.window => break,
                Event::DestroyNotify(event) => {
                    transfers.retain(|((window, _), _)| *window != event.window);
                }
                _ => {}
            }
        }
    }

    fn start_transfer(
        connection: &RustConnection,
        transfers: &Transfers,
        key: (Window, Atom),
        incr: Atom,
        offer: &Offer,
    ) -> bool {
        let (window, property) = key;
        if !watch_transfer(
            connection,
            window,
            EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY,
        ) {
            return false;
        }
        if !connection
            .change_property32(
                PropMode::REPLACE,
                window,
                property,
                incr,
                &[offer.bytes.len() as u32],
            )
            .is_ok_and(|request| request.check().is_ok())
        {
            stop_watching_transfer(connection, transfers, window);
            return false;
        }
        true
    }

    fn stop_watching_transfer(connection: &RustConnection, transfers: &Transfers, window: Window) {
        if !transfers
            .iter()
            .any(|((requestor, _), _)| *requestor == window)
        {
            watch_transfer(connection, window, EventMask::NO_EVENT);
        }
    }

    fn watch_transfer(connection: &RustConnection, window: Window, events: EventMask) -> bool {
        connection
            .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(events))
            .is_ok_and(|request| request.check().is_ok())
    }

    fn send_chunk(
        connection: &RustConnection,
        (window, property): (Window, Atom),
        target: Atom,
        bytes: &[u8],
    ) -> bool {
        connection
            .change_property8(PropMode::REPLACE, window, property, target, bytes)
            .is_ok_and(|request| request.check().is_ok())
    }

    fn notify_x11(connection: &RustConnection, request: SelectionRequestEvent, property: Atom) {
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        };
        let _ = connection.send_event(false, request.requestor, EventMask::NO_EVENT, notify);
        let _ = connection.flush();
    }

    fn read_x11(context: &X11Window, mime: &str, limit: usize) -> Result<Vec<u8>, ClipboardError> {
        let connection = &context.connection;
        let target = atom(connection, true, mime)?;
        if target == NONE || selection_owner(context)? == NONE {
            return Err(ClipboardError::ContentUnavailable);
        }
        let (expected_type, expected_format) = if mime == "TARGETS" {
            (u32::from(AtomEnum::ATOM), 32)
        } else {
            (target, 8)
        };
        let incr = atom(connection, false, "INCR")?;
        let property = atom(connection, false, "FRET_CLIPBOARD_MIME")?;
        connection
            .delete_property(context.window, property)
            .map_err(native_error)?
            .check()
            .map_err(native_error)?;
        let request = connection
            .convert_selection(
                context.window,
                context.clipboard,
                target,
                property,
                CURRENT_TIME,
            )
            .map_err(native_error)?;
        let sequence = request.sequence_number();
        request.check().map_err(native_error)?;
        const REPLY_TIMEOUT: Duration = Duration::from_secs(1);
        let mut deadline = Instant::now() + REPLY_TIMEOUT;
        let mut incremental = false;
        let mut bytes = Vec::new();
        while Instant::now() < deadline {
            let Some((event, event_sequence)) = connection
                .poll_for_event_with_sequence()
                .map_err(native_error)?
            else {
                thread::sleep(Duration::from_millis(2));
                continue;
            };
            if event_sequence < sequence {
                continue;
            }
            match event {
                Event::SelectionNotify(event)
                    if !incremental
                        && event.requestor == context.window
                        && event.selection == context.clipboard
                        && event.target == target =>
                {
                    if event.property != property {
                        return Err(ClipboardError::ContentUnavailable);
                    }
                }
                Event::PropertyNotify(event)
                    if incremental
                        && event.window == context.window
                        && event.atom == property
                        && event.state == Property::NEW_VALUE => {}
                _ => continue,
            }
            let data = connection
                .get_property(
                    true,
                    context.window,
                    property,
                    AtomEnum::ANY,
                    0,
                    u32::try_from(limit.saturating_sub(bytes.len()).div_ceil(4).max(1))
                        .unwrap_or(u32::MAX / 4),
                )
                .map_err(native_error)?
                .reply()
                .map_err(native_error)?;
            if data.bytes_after != 0 {
                return Err(ClipboardError::PayloadTooLarge);
            }
            if !incremental && data.type_ == incr && data.format == 32 {
                if data
                    .value32()
                    .and_then(|mut values| values.next())
                    .is_some_and(|len| len as usize > limit)
                {
                    return Err(ClipboardError::PayloadTooLarge);
                }
                incremental = true;
            } else if data.type_ != expected_type || data.format != expected_format {
                return Err(ClipboardError::ContentUnavailable);
            } else if data.value.len() > limit.saturating_sub(bytes.len()) {
                return Err(ClipboardError::PayloadTooLarge);
            } else if !incremental {
                return Ok(data.value);
            } else if data.value.is_empty() {
                return Ok(bytes);
            } else {
                bytes.try_reserve(data.value.len()).map_err(native_error)?;
                bytes.extend(data.value);
            }
            deadline = Instant::now() + REPLY_TIMEOUT;
        }
        Err(native_error("X11 clipboard transfer timed out"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_reject_empty_and_ambiguous_formats_before_accessing_the_os() {
        assert!(matches!(
            ClipboardOffer::new().validate(),
            Err(ClipboardError::EmptyOffer)
        ));
        assert!(ClipboardOffer::new().with_html("").validate().is_err());
        for name in ["text", "text/html", "text/plain", "image/*", "app/x; q=1"] {
            assert!(matches!(
                ClipboardOffer::new().with_binary(name, [1]),
                Err(ClipboardError::InvalidMime)
            ));
        }
        assert!(
            ClipboardOffer::new()
                .with_binary("application/x-test", [])
                .is_err()
        );
        let offer = ClipboardOffer::new()
            .with_html("<b>hi</b>")
            .with_text("hi")
            .with_binary("Application/X-Test", [0, 7])
            .unwrap();
        offer.validate().unwrap();
        assert_eq!(offer.binary.as_ref().unwrap().0, "application/x-test");
        assert_eq!(offer.text.as_deref(), Some("hi"));
        assert_eq!(offer.html.as_deref(), Some("<b>hi</b>"));
    }

    #[test]
    fn mixed_offer_encodes_the_image_once_and_keeps_all_fallbacks() {
        let image = ClipboardImage::new(1, 1, vec![255, 0, 0, 128]).unwrap();
        let offer = ClipboardOffer::new()
            .with_text("red")
            .with_html("<b>red</b>")
            .with_image(image)
            .with_binary("application/x-color", [0, 1, 0])
            .unwrap();
        let mut encoded = Vec::new();
        let formats = offer.representations(&mut encoded).unwrap();
        assert_eq!(formats[0], ("text/plain", b"red".as_slice()));
        assert_eq!(formats[1], ("application/x-color", &[0, 1, 0][..]));
        assert_eq!(formats[2].0, "image/png");
        assert!(formats[2].1.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(formats[3], ("text/html", b"<b>red</b>".as_slice()));
        assert_eq!(
            decode_png(formats[2].1, 4).unwrap().rgba(),
            &[255, 0, 0, 128]
        );
        assert!(matches!(
            decode_png(formats[2].1, 3),
            Err(ClipboardError::PayloadTooLarge)
        ));
    }

    #[test]
    fn pasteboard_png_precedes_tiff_and_obeys_the_decoded_budget() {
        let image = ClipboardImage::new(1, 1, vec![42, 0, 10, 127]).unwrap();
        let mixed = ClipboardOffer::new()
            .with_image(image.clone())
            .with_text("fallback");
        let mut bytes = Vec::new();
        mixed.representations(&mut bytes).unwrap();
        let read = |name: &str| {
            assert_eq!(name, "public.png");
            Ok(bytes.clone())
        };
        assert_eq!(pasteboard_png(4, read).unwrap(), Some(image));
        assert!(matches!(
            pasteboard_png(3, read),
            Err(ClipboardError::PayloadTooLarge)
        ));
        assert_eq!(
            pasteboard_png(4, |_| Err(ClipboardError::ContentUnavailable)).unwrap(),
            None
        );
        assert_eq!(pasteboard_png(4, |_| Ok(vec![0])).unwrap(), None);
    }

    #[test]
    fn wayland_aliases_only_an_explicit_plain_fallback() {
        let rich = ClipboardOffer::new()
            .with_html("<b>red</b>")
            .with_binary("application/json", b"{}".to_vec())
            .unwrap();
        let mut encoded = Vec::new();
        assert!(!wayland_plain_aliases(
            &rich.representations(&mut encoded).unwrap()
        ));
        let mixed = rich.with_text("red");
        let formats = mixed.representations(&mut encoded).unwrap();
        assert!(wayland_plain_aliases(&formats));
        assert_eq!(formats[0], ("text/plain", b"red".as_slice()));
    }

    #[test]
    fn one_targets_snapshot_even_on_failure_or_duplicate_candidates() {
        let mut reads = 0;
        let candidates = ["text/html", "text/html", "IMAGE/*", "text/plain", "image/*"];
        let mut probes = 0;
        let names = snapshot_formats(
            &candidates,
            || {
                reads += 1;
                Ok(["image/png", "UTF8_STRING"])
            },
            |names, name| {
                if name == "text/html" {
                    probes += 1;
                }
                Ok(names.contains(&name))
            },
        )
        .unwrap();
        assert_eq!(names, ["image/*", "text/plain"]);
        assert_eq!((reads, probes), (1, 1));
        assert!(
            snapshot_formats::<()>(
                &candidates,
                || {
                    reads += 1;
                    Err(ClipboardError::ContentUnavailable)
                },
                |_, _| panic!()
            )
            .is_err()
        );
        assert_eq!(reads, 2);
    }

    #[test]
    fn windows_secondary_png_uses_its_own_exact_length() {
        let mut record = windows_mime::length_record("application/x-color", 2);
        record.extend(windows_mime::length_record("image/png", 3));
        record.extend([0; 8]);
        assert_eq!(
            windows_read("application/x-color", &record, &[3, 0, 0, 0], 2).unwrap(),
            [3, 0]
        );
        assert_eq!(
            windows_read("image/png", &record, &[1, 2, 0, 0], 3).unwrap(),
            [1, 2, 0]
        );
        assert!(windows_read("image/png", &record, &[1, 2, 0, 1], 3).is_err());
    }

    #[test]
    fn metadata_probes_preserve_preferences_and_skip_invalid_types() {
        let mut seen = Vec::new();
        let formats = probe_formats(
            &[
                "not-mime",
                "IMAGE/*",
                "text/html",
                "TEXT/PLAIN",
                "text/plain",
            ],
            |name| {
                seen.push(name.to_owned());
                name != "text/html"
            },
        );
        assert_eq!(seen, ["image/*", "text/html", "text/plain"]);
        assert_eq!(formats, ["image/*", "text/plain"]);
        assert!(matches!(
            ClipboardService::default().has_format("text/"),
            Err(ClipboardError::InvalidMime)
        ));
    }

    #[test]
    fn formats_are_read_lazily_in_preference_order_with_size_caps() {
        let mut reads = Vec::new();
        let payload = negotiate(
            &["image/*", "TEXT/HTML", "text/plain", "image/png"],
            9,
            |mime, limit| {
                reads.push(mime.to_owned());
                assert_eq!(limit, 9);
                match mime {
                    "image/*" => Ok(ClipboardPayload::Image(
                        ClipboardImage::new(3, 1, vec![0; 12]).unwrap(),
                    )),
                    "text/html" => Err(ClipboardError::ContentUnavailable),
                    "text/plain" => Ok(ClipboardPayload::Text("ab👩‍💻c".into())),
                    _ => panic!("unused representation"),
                }
            },
        )
        .unwrap();
        assert_eq!(reads, ["image/*", "text/html", "text/plain"]);
        assert_eq!(payload, ClipboardPayload::Text("ab".into()));
        assert!(matches!(
            negotiate(&["text/html"], 1, |_, _| Ok(ClipboardPayload::Html(
                "<p>".into()
            ))),
            Err(ClipboardError::PayloadTooLarge)
        ));
    }

    #[test]
    fn text_limits_respect_complete_extended_graphemes() {
        for (input, limit, expected) in [
            ("a\u{301}z", 2, ""),
            ("x🇯🇵y", 8, "x"),
            ("x🇯🇵y", 9, "x🇯🇵"),
            ("a\r\nb", 2, "a"),
            ("abc", 0, ""),
        ] {
            assert_eq!(limit_text(input.into(), limit), expected);
        }
        assert!(matches!(
            negotiate(&["invalid"], 20, |_, _| panic!(
                "invalid preference reached native backend"
            )),
            Err(ClipboardError::InvalidMime)
        ));
    }

    #[test]
    fn rgba_adapter_preserves_pixel_order_and_alpha() {
        let pixels = vec![250, 0, 0, 7, 0, 250, 0, 19];
        let image = ClipboardImage::new(2, 1, pixels.clone()).unwrap();
        let native = image.as_native();
        assert_eq!((native.width, native.height), (2, 1));
        assert_eq!(native.bytes, Cow::Borrowed(pixels.as_slice()));
        assert_eq!(ClipboardImage::from_native(native).unwrap(), image);
    }

    #[test]
    fn rgba_adapter_rejects_empty_overflowing_and_wrong_sized_images() {
        for (width, height, bytes) in [(0, 1, 0), (1, 1, 3), (1, 1, 5), (u32::MAX, 2, 0)] {
            assert!(matches!(
                ClipboardImage::new(width, height, vec![0; bytes]),
                Err(ClipboardError::InvalidImage)
            ));
        }
        let malformed = arboard::ImageData {
            width: 2,
            height: 2,
            bytes: Cow::Borrowed(&[0; 4]),
        };
        assert!(matches!(
            ClipboardImage::from_native(malformed),
            Err(ClipboardError::InvalidImage)
        ));
    }

    #[test]
    fn mime_adapter_normalizes_names_and_rejects_parameters_and_invalid_labels() {
        assert_eq!(
            mime_name("Application/Vnd.Fret+JSON").unwrap(),
            "application/vnd.fret+json"
        );
        assert!(matches!(
            mime_name("application/octet-stream"),
            Ok(Cow::Borrowed(_))
        ));
        for invalid in [
            "text",
            "/plain",
            "text/",
            "text/*",
            "text//plain",
            "text/plain; charset=utf-8",
            " application/json",
            "application/\0",
            "text/日本語",
        ] {
            assert!(matches!(
                mime_name(invalid),
                Err(ClipboardError::InvalidMime)
            ));
        }
        assert!(mime_name(&format!("application/{}", "a".repeat(127))).is_ok());
        assert!(matches!(
            mime_name(&format!("application/{}", "a".repeat(128))),
            Err(ClipboardError::InvalidMime)
        ));
    }

    #[test]
    fn windows_length_preserves_binary_zeroes_and_ignores_unrelated_records() {
        let name = "application/vnd.fret";
        let mut record = windows_mime::length_record(name, 2);
        record.extend([0; 3]);
        let padded = [42, 0, 0, 0];
        let read = |mime, record: &[u8]| windows_read(mime, record, &padded, usize::MAX).unwrap();
        assert_eq!(read("application/vnd.fret.other", &record), padded);
        assert_eq!(read(name, &windows_mime::length_record(name, 10)), padded);
        assert_eq!(read(name, &windows_mime::length_record(name, 0)), padded);
        assert_eq!(read(name, &record), [42, 0]);
        assert!(
            windows_read(
                name,
                &windows_mime::length_record(name, 0),
                &[0],
                usize::MAX
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn windows_registration_preserves_the_native_name_at_the_small_buffer_boundary() {
        let name = format!("application/{}", "x".repeat(40));
        let registered = windows_mime::registration_name(&name);
        assert_eq!(registered.strip_suffix('\0'), Some(name.as_str()));
        assert!(matches!(
            windows_mime::registration_name("application/octet-stream"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn windows_length_record_accepts_padding_after_the_maximum_mime_name() {
        let name = format!(
            "{}/{}",
            "a".repeat(MIME_LABEL_MAX),
            "b".repeat(MIME_LABEL_MAX)
        );
        assert!(mime_name(&name).is_ok());
        let mut record = windows_mime::length_record(&name, 2);
        record.resize(record.len().next_multiple_of(16), 0);
        let payload = [0x0f, 0, 0, 0];
        assert_eq!(
            windows_read(&name, &record, &payload, usize::MAX).unwrap(),
            [0x0f, 0]
        );
    }

    #[test]
    fn windows_length_record_is_bounded_before_copying_native_bytes() {
        use std::num::NonZeroUsize;

        let mime = "application/octet-stream";
        let payload = [42, 0, 0, 0];
        for size in [NonZeroUsize::new(513), NonZeroUsize::new(1 << 20), None] {
            let logical_size = windows_mime::read_padding_record(mime, size, |_| {
                panic!("invalid clipboard length metadata must not be read");
            })
            .unwrap();
            let read = windows_mime::read_payload(payload.len(), logical_size, usize::MAX, |out| {
                out.copy_from_slice(&payload);
                Ok(out.len())
            })
            .unwrap();
            assert_eq!(read, payload);
        }
        let mut record = windows_mime::length_record(mime, 2);
        record.resize(512, 0);
        assert_eq!(
            windows_read(mime, &record, &payload, usize::MAX).unwrap(),
            [42, 0]
        );
    }

    fn windows_read(
        mime: &str,
        record: &[u8],
        payload: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, ClipboardError> {
        let logical_size = windows_mime::read_padding_record(
            mime,
            std::num::NonZeroUsize::new(record.len()),
            |out| {
                out.copy_from_slice(record);
                Ok(out.len())
            },
        )?;
        windows_mime::read_payload(payload.len(), logical_size, limit, |out| {
            out.copy_from_slice(payload);
            Ok(out.len())
        })
    }

    #[test]
    fn windows_mime_checks_limits_after_validating_bounded_zero_padding() {
        let mime = "application/octet-stream";
        let empty = windows_mime::length_record(mime, 0);
        assert!(windows_read(mime, &empty, &[0; 16], 0).unwrap().is_empty());

        let record = windows_mime::length_record(mime, 2);
        let padded = [42, 0, 0, 0];
        assert_eq!(windows_read(mime, &record, &padded, 2).unwrap(), [42, 0]);
        for attempt in [
            windows_read(mime, &record, &padded, 1),
            windows_read(mime, &record, &[42, 0, 7, 0], 2),
            windows_read("application/other", &record, &padded, 2),
        ] {
            assert!(matches!(attempt, Err(ClipboardError::PayloadTooLarge)));
        }
        assert!(matches!(
            windows_mime::read_payload(windows_mime::PAYLOAD_PADDING_MAX + 1, Some(0), 0, |_| {
                panic!("unbounded padding must not be copied");
            }),
            Err(ClipboardError::PayloadTooLarge)
        ));
    }

    #[test]
    fn native_errors_distinguish_missing_content_from_unsupported_selection() {
        assert!(matches!(
            standard_error(arboard::Error::ContentNotAvailable),
            ClipboardError::ContentUnavailable
        ));
        assert!(matches!(
            standard_error(arboard::Error::ClipboardNotSupported),
            ClipboardError::Unsupported(_)
        ));
        assert!(matches!(
            standard_error(arboard::Error::ClipboardOccupied),
            ClipboardError::Native(_)
        ));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn unsupported_primary_selection_does_not_open_the_default_clipboard() {
        let mut service = ClipboardService::default();
        assert!(matches!(
            service.get_primary_text(),
            Err(ClipboardError::Unsupported("primary selection"))
        ));
        assert!(matches!(
            service.set_primary_text("selected"),
            Err(ClipboardError::Unsupported("primary selection"))
        ));
        assert!(service.standard.is_none());
    }
}
