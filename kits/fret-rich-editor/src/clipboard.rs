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
    /// Copy committed content within the default clipboard import limits.
    pub fn copy_selection(&self) -> Result<Option<RichClipboardOffer>, DocError> {
        self.copy_selection_with_limits(DecodeLimits::default())
    }
    /// Validate the native representation against the receiving decoder before
    /// publishing anything. Portable fallbacks have independent byte budgets.
    pub fn copy_selection_with_limits(
        &self,
        limits: DecodeLimits,
    ) -> Result<Option<RichClipboardOffer>, DocError> {
        if self.protected {
            return Err(DocError::Clipboard);
        }
        let Some([a, b]) = self.selection else {
            return Ok(None);
        };
        let state = self.state();
        let slice = if self.is_whole_document_selection([a, b]) {
            if state.total_blocks() > limits.max_blocks as u64
                || state.native_utf8_len() > limits.max_bytes as u64
            {
                return Err(DocError::Clipboard);
            }
            DocSlice::Blocks(state.export_blocks_bounded(limits)?)
        } else {
            if a == b {
                return Ok(None);
            }
            let bytes = if a.block() == b.block() {
                a.offset().abs_diff(b.offset()) as u64
            } else {
                let native = state.native_text();
                native.offsets(a)?.0.abs_diff(native.offsets(b)?.0)
            };
            if bytes > limits.max_bytes as u64 {
                return Err(DocError::Clipboard);
            }
            state.extract_selection_bounded(&DocSelection::Text(a, b), limits)?
        };
        let mut offer = RichClipboardOffer::default();
        #[cfg(feature = "formats")]
        {
            let bytes = slice
                .encode_bounded(limits)
                .map_err(|_| DocError::Clipboard)?;
            if DocSlice::decode(&bytes, limits).is_err() {
                return Err(DocError::Clipboard);
            }
            offer.rich_json = Some(bytes);
            offer.html = slice.to_html_bounded(limits.max_bytes);
        }
        if let Some(plain) = slice.plain_text_bounded(limits.max_bytes) {
            offer.plain_text = plain;
        } else if offer.rich_json.is_none() {
            return Err(DocError::Clipboard);
        }
        Ok(Some(offer))
    }
    /// Cut in one undo frame using the default clipboard limits.
    pub fn cut_selection(&mut self) -> Result<Option<RichClipboardOffer>, DocError> {
        self.cut_selection_with_limits(DecodeLimits::default())
    }
    /// Validate before settling input or editing. Hosts with fallible clipboard
    /// writes should copy first and call [`Self::delete_selection`] on success.
    pub fn cut_selection_with_limits(
        &mut self,
        limits: DecodeLimits,
    ) -> Result<Option<RichClipboardOffer>, DocError> {
        let offer = self.copy_selection_with_limits(limits)?;
        self.cancel_composition();
        if offer.is_some() {
            self.delete_selection()?;
        }
        self.flush_pending_stream();
        Ok(offer)
    }
    /// Delete a nonempty selection in one history frame. A whole document
    /// leaves a neutral paragraph ready to receive any structural paste.
    pub fn delete_selection(&mut self) -> Result<(), DocError> {
        if self.is_composing() {
            return Err(DocError::StalePatch);
        }
        let Some([a, b]) = self.selection else {
            return Ok(());
        };
        if self.is_whole_document_selection([a, b]) {
            self.replace_forest(DocSlice::Blocks(vec![doc::Block::default()]))
        } else if a != b {
            self.insert_text("")
        } else {
            Ok(())
        }
    }
    fn replace_forest(&mut self, slice: DocSlice) -> Result<(), DocError> {
        let old = self.doc.snapshot();
        let commit = self.doc.replace_selection_with_selection(
            DocSelection::Blocks(old.root_ids()),
            slice,
            self.directed(),
            |c| input::replacement_selection(c, None),
        )?;
        self.after_change(&old, &commit, false);
        Ok(())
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
        // A divider or host widget carries real content even when its text
        // projection is empty. Reject before settling preedit or pending edits.
        let [a, b] = self.selection.ok_or(DocError::InvalidBoundary)?;
        if !self.is_whole_document_selection([a, b])
            && a.block() == b.block()
            && matches!(
                self.state().block_by_id(a.block())?.kind(),
                Kind::CodeBlock { .. } | Kind::TableCell
            )
            && slice.as_blocks().is_some()
            && !slice.is_empty()
            && slice.plain_text().is_empty()
        {
            return Err(DocError::Schema);
        }
        self.cancel_composition();
        self.flush_pending_stream();
        let [a, b] = self.selection.ok_or(DocError::InvalidBoundary)?;
        let whole = self.is_whole_document_selection([a, b]);
        let state = self.state();
        if a.block() == b.block()
            && state.block_by_id(a.block())?.code().is_some()
            && (!whole || slice.as_blocks().is_none())
        {
            self.replace([a, b], &slice.plain_text(), None)?;
            return Ok(source);
        }
        let empty_document =
            a == b && state.total_blocks() == 1 && state.block_by_id(a.block())?.end() == 0;
        let forest_target = empty_document || whole;
        // Pasting a single plain paragraph copied via SelectAll into a single
        // inline-bearing block stays inline instead of splitting it; cross-block
        // selections keep the structural slice so marks and inline objects stay lossless.
        let inline_target = !forest_target
            && a.block() == b.block()
            && state.block_by_id(a.block())?.inline().is_some();
        let slice = if inline_target
            && let Some([p]) = slice.as_blocks()
            && p.kind == Kind::Paragraph
            && p.attrs.is_empty()
        {
            DocSlice::Inline(p.content.clone().into())
        } else {
            slice
        };
        let old = self.doc.snapshot();
        // An open fragment can fit the existing shells even when inserting
        // its blocks as new siblings would violate the schema or depth limit.
        let fallback = if forest_target {
            let plain = slice.plain_text();
            (!plain.is_empty())
                .then(|| DocSlice::Blocks(vec![doc::Block::new(Kind::Paragraph, &plain)]))
        } else {
            match slice.as_blocks() {
                Some([p]) if p.kind == Kind::Paragraph => {
                    Some(DocSlice::Inline(p.content.clone().into()))
                }
                Some(_) => Some(DocSlice::text(&slice.plain_text())),
                None if a.block() != b.block() => Some(DocSlice::text(&slice.plain_text())),
                None => None,
            }
        };
        let mut replace_with = |slice: DocSlice, use_forest: bool| {
            let target = if use_forest {
                DocSelection::Blocks(old.root_ids())
            } else {
                DocSelection::Text(a, b)
            };
            self.doc
                .replace_selection_with_selection(target, slice, self.directed(), |c| {
                    input::replacement_selection(c, None)
                })
        };
        let use_forest = slice.as_blocks().is_some() && forest_target;
        let commit = match replace_with(slice, use_forest) {
            Err(error @ (DocError::Schema | DocError::Depth)) => {
                let fallback = fallback.filter(|s| !s.is_empty()).ok_or(error)?;
                let fallback_forest = fallback.as_blocks().is_some() && forest_target;
                replace_with(fallback, fallback_forest)?
            }
            result => result?,
        };
        self.after_change(&old, &commit, false);
        self.flow.pending_caret_reveal = true;
        Ok(source)
    }
}

#[cfg(all(test, feature = "formats"))]
mod tests {
    use super::*;
    use doc::{Block, DocumentId, HistoryLimits};

    #[test]
    fn large_forest_cut_and_paste_fit_default_history() {
        let mut blocks = vec![Block::new(Kind::Heading { level: 1 }, "Heading")];
        blocks.extend((1..10_000).map(|i| Block::new(Kind::Paragraph, &i.to_string())));
        let mut doc = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            blocks.clone(),
        )
        .unwrap();
        let limits = HistoryLimits::default();
        doc.set_limits(limits);
        let mut view = RichEditorView::new(doc, Default::default(), Default::default());
        view.select_all().unwrap();
        let clip = view.cut_selection().unwrap().unwrap();
        assert_eq!(view.state().stats().pages, 1);
        assert_eq!(view.state().export_blocks(), [Block::default()]);
        view.paste_clipboard(&clip, Default::default()).unwrap();
        assert!(view.state().stats().pages <= 350);
        assert!(view.doc.history().undo_len() >= 2);
        assert!(view.doc.history().retained_bytes() <= limits.max_retained_bytes);
        assert_eq!(view.state().export_blocks(), blocks);
        assert!(view.undo().unwrap());
        assert_eq!(view.state().export_blocks(), [Block::default()]);
        assert!(view.undo().unwrap());
        assert_eq!(view.state().export_blocks(), blocks);
        assert!(view.redo().unwrap());
        assert_eq!(view.state().export_blocks(), [Block::default()]);
        assert!(view.redo().unwrap());
        assert_eq!(view.state().export_blocks(), blocks);
    }
}
