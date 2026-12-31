use super::*;
use doc::{DecodeLimits, DocSlice};

/// Representations of one clipboard item, in host-independent storage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichClipboardOffer {
    plain_text: String,
    html: Option<String>,
    rich_json: Option<Vec<u8>>,
}
impl RichClipboardOffer {
    /// Start with the portable fallback.
    pub fn new(plain_text: impl Into<String>) -> Self {
        Self {
            plain_text: plain_text.into(),
            ..Self::default()
        }
    }
    /// Supply HTML for allowlist import.
    #[must_use]
    pub fn with_html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }
    /// Supply the versioned [`doc::FRET_RICH_DOC_MIME`] representation.
    #[must_use]
    pub fn with_rich_json(mut self, bytes: Vec<u8>) -> Self {
        self.rich_json = Some(bytes);
        self
    }
    /// Portable text.
    pub fn plain_text(&self) -> &str {
        &self.plain_text
    }
    /// Untrusted HTML, if offered.
    pub fn html(&self) -> Option<&str> {
        self.html.as_deref()
    }
    /// Encoded document slice, if offered.
    pub fn rich_json(&self) -> Option<&[u8]> {
        self.rich_json.as_deref()
    }
    /// Whether all representations are absent or empty.
    pub fn is_empty(&self) -> bool {
        self.plain_text.is_empty()
            && self.html().is_none_or(str::is_empty)
            && self.rich_json().is_none_or(<[u8]>::is_empty)
    }
    fn negotiate(
        &self,
        limits: DecodeLimits,
    ) -> Result<Option<(ClipboardPasteSource, DocSlice)>, DocError> {
        let rejected = self.plain_text.len() > limits.max_bytes;
        #[cfg(feature = "formats")]
        let rejected = {
            let mut rejected = rejected;
            if let Some(bytes) = self.rich_json().filter(|b| !b.is_empty()) {
                match DocSlice::decode(bytes, limits) {
                    Ok(slice) if !slice.is_empty() => {
                        return Ok(Some((ClipboardPasteSource::RichJson, slice)));
                    }
                    Err(DocError::Clipboard | DocError::Depth) => rejected = true,
                    _ => {}
                }
            }
            if let Some(html) = self.html().filter(|s| !s.is_empty()) {
                match DocSlice::from_html(html, limits) {
                    Ok(slice) if !slice.is_empty() => {
                        return Ok(Some((ClipboardPasteSource::Html, slice)));
                    }
                    Err(DocError::Clipboard | DocError::Depth) => rejected = true,
                    _ => {}
                }
            }
            rejected
        };
        if !self.plain_text.is_empty() && self.plain_text.len() <= limits.max_bytes {
            return Ok(Some((
                ClipboardPasteSource::PlainText,
                DocSlice::text(&self.plain_text),
            )));
        }
        if rejected {
            return Err(DocError::Clipboard);
        }
        Ok(None)
    }
}
/// Representation accepted before adapting to the destination block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardPasteSource {
    /// Native document fragment.
    RichJson,
    /// Sanitized HTML.
    Html,
    /// Unformatted text.
    PlainText,
    /// No usable representation.
    Empty,
}
impl RichEditorView {
    /// Copy committed content, preserving inline objects in the native format.
    pub fn copy_selection(&self) -> Result<Option<RichClipboardOffer>, DocError> {
        if self.protected {
            return Err(DocError::Clipboard);
        }
        let Some([a, b]) = self.selection.filter(|[a, b]| a != b) else {
            return Ok(None);
        };
        let slice = self.state().extract_selection(&DocSelection::Text(a, b))?;
        let offer = RichClipboardOffer::new(slice.plain_text());
        #[cfg(feature = "formats")]
        let offer = RichClipboardOffer {
            html: Some(slice.to_html()),
            rich_json: slice.encode().ok(),
            ..offer
        };
        Ok(Some(offer))
    }
    /// Cut in one undo frame, after settling pending input.
    pub fn cut_selection(&mut self) -> Result<Option<RichClipboardOffer>, DocError> {
        if self.protected {
            return Err(DocError::Clipboard);
        }
        self.cancel_composition();
        self.flush_pending_stream();
        let offer = self.copy_selection()?;
        if offer.is_some() {
            self.insert_text("")?;
        }
        Ok(offer)
    }
    /// Decode in fidelity order and replace the directed selection atomically.
    pub fn paste_clipboard(
        &mut self,
        offer: &RichClipboardOffer,
        limits: DecodeLimits,
    ) -> Result<ClipboardPasteSource, DocError> {
        let Some((source, slice)) = offer.negotiate(limits)? else {
            return Ok(ClipboardPasteSource::Empty);
        };
        self.cancel_composition();
        self.flush_pending_stream();
        let [a, b] = self.selection.ok_or(DocError::InvalidBoundary)?;
        let old = self.doc.snapshot();
        if a.block() == b.block() && old.block_by_id(a.block())?.code().is_some() {
            self.replace([a, b], &slice.plain_text(), None)?;
            return Ok(source);
        }
        // An open fragment can fit the existing shells even when inserting
        // its blocks as new siblings would violate the schema or depth limit.
        let fallback = match slice.as_blocks() {
            Some([p]) if p.kind == Kind::Paragraph => {
                Some(DocSlice::Inline(p.content.clone().into()))
            }
            Some(_) => Some(DocSlice::text(&slice.plain_text())),
            None if a.block() != b.block() => Some(DocSlice::text(&slice.plain_text())),
            None => None,
        };
        let mut replace = |slice| {
            self.doc.replace_selection_with_selection(
                DocSelection::Text(a, b),
                slice,
                self.directed(),
                |c| input::replacement_selection(c, None),
            )
        };
        let commit = match replace(slice) {
            Err(error @ (DocError::Schema | DocError::Depth)) => replace(fallback.ok_or(error)?)?,
            result => result?,
        };
        self.after_change(&old, &commit, false);
        Ok(source)
    }
}
