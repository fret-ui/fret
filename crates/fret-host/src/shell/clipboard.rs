//! Clipboard access shared by all native windows in a host session.

use std::{borrow::Cow, fmt};

#[cfg(target_os = "linux")]
use fret_platform_linux::clipboard as linux;
#[cfg(target_os = "windows")]
use fret_platform_windows::clipboard as native_mime;
use thiserror::Error;
use unicode_segmentation::UnicodeSegmentation;

const MIME_LABEL_MAX: usize = 127;
pub(super) const TEXT_INPUT_LIMIT: usize = 1024 * 1024;

/// Failure to validate, transfer or decode clipboard content.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ClipboardError {
    /// The named operation is unsupported by this backend.
    #[error("{0} is unavailable on the current clipboard backend")]
    Unsupported(&'static str),
    /// No matching representation is currently available.
    #[error("the clipboard has no content in the requested format")]
    ContentUnavailable,
    /// The dimensions or RGBA buffer are invalid.
    #[error("clipboard image must contain exactly width × height × 4 RGBA bytes")]
    InvalidImage,
    /// The MIME label is malformed or reserved.
    #[error("clipboard MIME type must be a bare type/subtype")]
    InvalidMime,
    /// An offer lacks a usable representation.
    #[error("clipboard offers must contain a non-empty representation")]
    EmptyOffer,
    /// The payload exceeds the applicable byte budget.
    #[error("clipboard payload exceeds the native transfer limit")]
    PayloadTooLarge,
    /// The underlying clipboard service failed.
    #[error("native clipboard operation failed: {0}")]
    Native(String),
}

/// A selected clipboard representation. `image/*` requests a decoded RGBA8 image;
/// an exact binary MIME name requests its encoded payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPayload {
    /// Plain UTF-8 text.
    Text(String),
    /// HTML markup.
    Html(String),
    /// Decoded RGBA image.
    Image(ClipboardImage),
    /// Encoded application data.
    Binary {
        /// Normalized MIME type.
        mime: String,
        /// Exact bytes of the selected representation.
        bytes: Vec<u8>,
    },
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
    /// Create an empty offer to populate with representations.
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
    /// Set the plain-text fallback.
    #[must_use]
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }
    /// Set the HTML representation.
    #[must_use]
    pub fn with_html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }
    /// Set the decoded image representation.
    #[must_use]
    pub fn with_image(mut self, image: ClipboardImage) -> Self {
        self.image = Some(image);
        self
    }
    /// Add a nonempty binary representation under a validated MIME name.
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

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Borrow tightly packed RGBA8 pixels.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Take ownership of the RGBA8 buffer.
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
            let names: Vec<_> = candidates
                .iter()
                .filter_map(|name| candidate(name).ok())
                .collect();
            self.mime.available(&names).unwrap_or_default()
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
            self.mime
                .available(&[mime])
                .map_err(ClipboardError::from)
                .map(|names| !names.is_empty())
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            native_mime::has(&mime).map_err(ClipboardError::from)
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
                self.mime
                    .set_all(&representations)
                    .map_err(ClipboardError::from)
            }
            #[cfg(target_os = "macos")]
            {
                native_mime::set_all(&representations).map_err(ClipboardError::from)
            }
            #[cfg(target_os = "windows")]
            {
                let dib_image = offer.image.as_ref().map(|image| native_mime::RgbaImage {
                    width: image.width(),
                    height: image.height(),
                    rgba: image.rgba(),
                });
                native_mime::set_all_with_image(&representations, dib_image)
                    .map_err(ClipboardError::from)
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

    /// Read text truncated at a grapheme boundary within the byte budget.
    pub fn get_text_limited(&mut self, max_bytes: usize) -> Result<String, ClipboardError> {
        self.get_text().map(|text| limit_text(text, max_bytes))
    }

    /// Read primary-selection text within a grapheme-safe byte budget.
    pub fn get_primary_text_limited(&mut self, max_bytes: usize) -> Result<String, ClipboardError> {
        self.get_primary_text()
            .map(|text| limit_text(text, max_bytes))
    }

    /// Read plain text from the standard clipboard.
    pub fn get_text(&mut self) -> Result<String, ClipboardError> {
        self.standard()?.get_text().map_err(standard_error)
    }

    /// Replace the standard clipboard with plain text.
    pub fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.standard()?.set_text(text).map_err(standard_error)
    }

    /// Read HTML from the standard clipboard.
    pub fn get_html(&mut self) -> Result<String, ClipboardError> {
        self.standard()?.get().html().map_err(standard_error)
    }

    /// Offers HTML with an optional plain-text alternative in the same clipboard item.
    pub fn set_html(&mut self, html: &str, plain_text: Option<&str>) -> Result<(), ClipboardError> {
        #[cfg(target_os = "linux")]
        if linux::has_wayland_display() {
            let mut formats = Vec::new();
            if let Some(text) = plain_text {
                formats.push(("text/plain", text.as_bytes()));
            }
            formats.push(("text/html", html.as_bytes()));
            return self.mime.set_all(&formats).map_err(ClipboardError::from);
        }
        self.standard()?
            .set_html(html, plain_text)
            .map_err(standard_error)
    }

    /// Read the current image as tightly packed RGBA8.
    pub fn get_image(&mut self) -> Result<ClipboardImage, ClipboardError> {
        self.get_image_limited(usize::MAX)
    }

    fn get_image_limited(&mut self, limit: usize) -> Result<ClipboardImage, ClipboardError> {
        #[cfg(target_os = "macos")]
        if let Some(image) = pasteboard_png(limit, |name, raw_limit| {
            native_mime::get(name, raw_limit).map_err(ClipboardError::from)
        })? {
            return Ok(image);
        }
        #[cfg(target_os = "windows")]
        if let Some(image) = windows_png(limit, |name, raw_limit| {
            native_mime::get(name, raw_limit).map_err(ClipboardError::from)
        })? {
            return Ok(image);
        }
        #[cfg(target_os = "linux")]
        if let Some(image) = linux_png(limit, |name, raw_limit| {
            self.mime.get(name, raw_limit).map_err(ClipboardError::from)
        })? {
            return Ok(image);
        }
        // arboard reads public.tiff on macOS, CF_DIBV5/CF_DIB on Windows, and
        // standard image selections on Linux.
        let image = self.standard()?.get_image().map_err(standard_error)?;
        if image.bytes.len() > limit {
            return Err(ClipboardError::PayloadTooLarge);
        }
        ClipboardImage::from_native(image)
    }

    /// Replace the standard clipboard with an image.
    pub fn set_image(&mut self, image: &ClipboardImage) -> Result<(), ClipboardError> {
        self.standard()?
            .set_image(image.as_native())
            .map_err(standard_error)
    }

    /// Reads a binary format using its lowercase, parameter-free MIME type as the native name.
    pub fn get_mime(&mut self, mime: &str) -> Result<Vec<u8>, ClipboardError> {
        self.get_mime_limited(mime, usize::MAX)
    }

    /// Read an intact binary representation within the byte budget.
    pub fn get_mime_limited(
        &mut self,
        mime: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ClipboardError> {
        let mime = mime_name(mime)?;
        #[cfg(target_os = "linux")]
        {
            self.mime
                .get(&mime, max_bytes)
                .map_err(ClipboardError::from)
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            native_mime::get(&mime, max_bytes).map_err(ClipboardError::from)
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
            self.mime.set(&mime, bytes).map_err(ClipboardError::from)
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            native_mime::set(&mime, bytes).map_err(ClipboardError::from)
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

#[cfg(target_os = "macos")]
use fret_platform_macos::clipboard::ReadError;
#[cfg(target_os = "linux")]
use linux::ReadError;
#[cfg(target_os = "windows")]
use native_mime::ReadError;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
impl From<ReadError> for ClipboardError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::ContentUnavailable => Self::ContentUnavailable,
            ReadError::Unsupported => Self::Unsupported("clipboard selection"),
            ReadError::PayloadTooLarge => Self::PayloadTooLarge,
            ReadError::Native(message) => Self::Native(message),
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

#[cfg(target_os = "macos")]
use fret_platform_macos::clipboard::IMAGE_TYPES;
#[cfg(all(not(target_os = "macos"), test))]
const IMAGE_TYPES: [&str; 2] = ["public.png", "public.tiff"];

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
fn png_raw_limit(limit: usize) -> usize {
    limit.saturating_mul(2).max(256 * 1024)
}

#[cfg(any(target_os = "macos", test))]
fn pasteboard_png(
    limit: usize,
    read: impl FnOnce(&str, usize) -> Result<Vec<u8>, ClipboardError>,
) -> Result<Option<ClipboardImage>, ClipboardError> {
    let [png, _tiff] = IMAGE_TYPES;
    match read(png, png_raw_limit(limit)).and_then(|bytes| decode_png(&bytes, limit)) {
        Ok(image) => Ok(Some(image)),
        Err(ClipboardError::InvalidImage | ClipboardError::ContentUnavailable) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_png(
    limit: usize,
    mut read: impl FnMut(&str, usize) -> Result<Vec<u8>, ClipboardError>,
) -> Result<Option<ClipboardImage>, ClipboardError> {
    let raw_limit = png_raw_limit(limit);
    for name in ["PNG", "image/png"] {
        match read(name, raw_limit).and_then(|bytes| decode_png(&bytes, limit)) {
            Ok(image) => return Ok(Some(image)),
            Err(ClipboardError::InvalidImage | ClipboardError::ContentUnavailable) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(any(target_os = "linux", test))]
fn linux_png(
    limit: usize,
    read: impl FnOnce(&str, usize) -> Result<Vec<u8>, ClipboardError>,
) -> Result<Option<ClipboardImage>, ClipboardError> {
    match read("image/png", png_raw_limit(limit)).and_then(|bytes| decode_png(&bytes, limit)) {
        Ok(image) => Ok(Some(image)),
        Err(
            ClipboardError::InvalidImage
            | ClipboardError::ContentUnavailable
            | ClipboardError::Unsupported(_),
        ) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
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
    pub(super) use fret_platform_macos::clipboard::get;
    use fret_platform_macos::clipboard::{self, ReadError};

    pub(super) fn set(mime: &str, bytes: &[u8]) -> Result<(), ReadError> {
        set_all(&[(mime, bytes)])
    }

    pub(super) fn has(mime: &str) -> Result<bool, ReadError> {
        Ok(clipboard::has(mime))
    }

    pub(super) fn set_all(formats: &[(&str, &[u8])]) -> Result<(), ReadError> {
        clipboard::set_all(formats).map_err(ReadError::Native)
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
        let read = |name: &str, raw_limit: usize| {
            assert_eq!(name, "public.png");
            assert_eq!(raw_limit, png_raw_limit(4));
            Ok(bytes.clone())
        };
        assert_eq!(pasteboard_png(4, read).unwrap(), Some(image));
        assert!(matches!(
            pasteboard_png(3, |name, raw_limit| {
                assert_eq!(name, "public.png");
                assert_eq!(raw_limit, png_raw_limit(3));
                Ok(bytes.clone())
            }),
            Err(ClipboardError::PayloadTooLarge)
        ));
        assert!(matches!(
            pasteboard_png(4, |_, _| Err(ClipboardError::PayloadTooLarge)),
            Err(ClipboardError::PayloadTooLarge)
        ));
        assert_eq!(
            pasteboard_png(4, |_, _| Err(ClipboardError::ContentUnavailable)).unwrap(),
            None
        );
        assert_eq!(pasteboard_png(4, |_, _| Ok(vec![0])).unwrap(), None);
    }

    #[test]
    fn windows_png_prefers_png_then_image_png_and_respects_budget() {
        let image = ClipboardImage::new(1, 1, vec![42, 0, 10, 127]).unwrap();
        let mixed = ClipboardOffer::new()
            .with_image(image.clone())
            .with_text("fallback");
        let mut bytes = Vec::new();
        mixed.representations(&mut bytes).unwrap();

        let mut seen = Vec::new();
        let found = windows_png(4, |name, raw_limit| {
            assert_eq!(raw_limit, png_raw_limit(4));
            seen.push(name.to_owned());
            if name == "image/png" {
                Ok(bytes.clone())
            } else {
                Err(ClipboardError::ContentUnavailable)
            }
        })
        .unwrap();
        assert_eq!(seen, ["PNG", "image/png"]);
        assert_eq!(found, Some(image));
        assert!(matches!(
            windows_png(3, |_, _| Ok(bytes.clone())),
            Err(ClipboardError::PayloadTooLarge)
        ));
        assert_eq!(
            windows_png(4, |_, _| Err(ClipboardError::ContentUnavailable)).unwrap(),
            None
        );
        assert_eq!(windows_png(4, |_, _| Ok(vec![0])).unwrap(), None);
    }

    #[test]
    fn linux_png_reads_image_png_with_bounded_raw_budget() {
        assert_eq!(png_raw_limit(4), 256 * 1024);
        assert_eq!(png_raw_limit(1_000_000), 2_000_000);
        assert_eq!(png_raw_limit(usize::MAX), usize::MAX);

        let image = ClipboardImage::new(1, 1, vec![42, 0, 10, 127]).unwrap();
        let mixed = ClipboardOffer::new()
            .with_image(image.clone())
            .with_text("fallback");
        let mut bytes = Vec::new();
        mixed.representations(&mut bytes).unwrap();

        let found = linux_png(4, |name, raw_limit| {
            assert_eq!(name, "image/png");
            assert_eq!(raw_limit, png_raw_limit(4));
            Ok(bytes.clone())
        })
        .unwrap();
        assert_eq!(found, Some(image));
        assert!(matches!(
            linux_png(3, |_, _| Ok(bytes.clone())),
            Err(ClipboardError::PayloadTooLarge)
        ));
        assert!(matches!(
            linux_png(4, |_, _| Err(ClipboardError::PayloadTooLarge)),
            Err(ClipboardError::PayloadTooLarge)
        ));
        assert_eq!(
            linux_png(4, |_, _| Err(ClipboardError::ContentUnavailable)).unwrap(),
            None
        );
        assert_eq!(
            linux_png(4, |_, _| Err(ClipboardError::Unsupported(
                "clipboard selection"
            )))
            .unwrap(),
            None
        );
        assert_eq!(linux_png(4, |_, _| Ok(vec![0])).unwrap(), None);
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
        let longest = format!(
            "{}/{}",
            "a".repeat(MIME_LABEL_MAX),
            "b".repeat(MIME_LABEL_MAX)
        );
        assert_eq!(mime_name(&longest).unwrap().len(), u8::MAX as usize);
        assert!(mime_name(&format!("application/{}", "a".repeat(127))).is_ok());
        assert!(matches!(
            mime_name(&format!("application/{}", "a".repeat(128))),
            Err(ClipboardError::InvalidMime)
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
