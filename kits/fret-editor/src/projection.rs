//! Bounded IME and AccessKit `TextRun`
//! projection over large [`Rope`] documents.
//!
//! Projects ONLY a bounded UTF-8 byte window (default `16 KiB`) covering the visible viewport
//! and active selection neighborhood, keeping memory and CPU cost strictly `O(viewport)` even
//! on `100,000+`-line documents (ADR-0030).

use std::ops::Range;

use fret_core::text::{TextDirection, Utf16Range};
use fret_render::Rect;

use crate::{Rope, SelectionRange, VisualAffinity, WindowUtf16, is_word_char, resolve_seam};

/// Default byte budget for windowed IME and AccessKit projection (`16 KiB`).
pub const DEFAULT_MAX_WINDOW_BYTES: usize = 16 * 1024;
/// Default padding kept around the active selection when centering a bounded window.
pub const DEFAULT_SELECTION_PADDING_BYTES: usize = 1_024;
/// Default maximum number of AccessKit text runs emitted per projection snapshot.
pub const DEFAULT_MAX_PROJECTED_RUNS: usize = 512;

/// Configuration bounding windowed IME and AccessKit projection memory and latency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct WindowedProjectionConfig {
    /// Strict upper bound on projected window text byte length (defaults to `16 KiB`).
    pub max_window_bytes: usize,
    /// Padding in bytes reserved around the active selection when centering the window.
    pub selection_padding_bytes: usize,
    /// Upper bound on emitted [`WindowedTextRun`] descriptors (`0` emits zero runs).
    pub max_runs: usize,
}

impl Default for WindowedProjectionConfig {
    fn default() -> Self {
        Self {
            max_window_bytes: DEFAULT_MAX_WINDOW_BYTES,
            selection_padding_bytes: DEFAULT_SELECTION_PADDING_BYTES,
            max_runs: DEFAULT_MAX_PROJECTED_RUNS,
        }
    }
}

impl WindowedProjectionConfig {
    /// Edits configuration via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

/// Active OS IME composition (preedit) attached to the editor surface without committing to the
/// backing [`Rope`] until the IME finalizes it.
#[derive(Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActivePreedit {
    /// Document UTF-8 byte offset where the active composition is anchored.
    pub anchor_byte: usize,
    replace_range: Option<Range<usize>>,
    /// Uncommitted composition text displayed inline with an underline.
    pub text: String,
    /// Highlighted subrange within [`Self::text`] (UTF-8 byte offsets).
    pub cursor_utf8: Range<usize>,
    pub(crate) reversed: bool,
    // An explicit empty splice is still visible. Only ClearMarkedText hides it.
    pub(crate) awaiting_commit: bool,
}

impl ActivePreedit {
    /// Creates an active preedit composition anchored at `anchor_byte`.
    #[must_use]
    pub fn new(anchor_byte: usize, text: impl Into<String>, cursor_utf8: Range<usize>) -> Self {
        let text = text.into();
        let start = text.floor_char_boundary(cursor_utf8.start.min(text.len()));
        let end = text
            .ceil_char_boundary(cursor_utf8.end.min(text.len()))
            .max(start);
        Self {
            anchor_byte,
            replace_range: None,
            text,
            cursor_utf8: start..end,
            reversed: false,
            awaiting_commit: false,
        }
    }

    /// Keep the anchor at the high end and the focus at the low end.
    #[must_use]
    pub fn with_reversed_selection(mut self, reversed: bool) -> Self {
        self.reversed = reversed;
        self
    }

    /// Binds this composition to a half-open range in the original document.
    #[must_use]
    pub fn with_replace_range(mut self, range: Range<usize>) -> Self {
        self.anchor_byte = range.start;
        self.replace_range = Some(range.start..range.end.max(range.start));
        self
    }

    /// Original document bytes hidden while the composition is displayed.
    #[must_use]
    pub fn replace_range(&self) -> Range<usize> {
        self.explicit_replace_range()
            .unwrap_or(self.anchor_byte..self.anchor_byte)
    }

    /// The explicitly supplied range, including an explicit insertion at the anchor.
    #[must_use]
    pub fn explicit_replace_range(&self) -> Option<Range<usize>> {
        self.replace_range
            .clone()
            .filter(|r| r.start == self.anchor_byte)
    }

    pub(crate) fn joins_base_break(&self, rope: &Rope) -> bool {
        let r = self.replace_range();
        self.text.is_empty()
            && rope.char_before(r.start) == Some('\r')
            && rope.char_at(r.end) == Some('\n')
    }
    // A synthesized hard break has two visual stops. The neighboring paragraph
    // owns the stop outside the shaped splice, even when the splice is empty.
    pub(crate) fn adjacent_stop(&self, rope: &Rope) -> Option<(usize, crate::VisualAffinity)> {
        let focus = if self.reversed {
            self.cursor_utf8.start
        } else {
            self.cursor_utf8.end
        };
        self.adjacent_stop_at(rope, focus)
    }
    pub(crate) fn adjacent_stop_at(
        &self,
        rope: &Rope,
        focus: usize,
    ) -> Option<(usize, crate::VisualAffinity)> {
        let raw = self.display_range(rope);
        let range = self.replace_range();
        if focus < raw.start {
            Some((range.start - 1, crate::VisualAffinity::Upstream))
        } else if focus > raw.end || self.joins_base_break(rope) {
            Some((range.end + 1, crate::VisualAffinity::Downstream))
        } else {
            None
        }
    }
    // The adjacent document line already owns a hard break at a CRLF join.
    // Shape it exactly once, retaining raw offsets for the exposed composition.
    pub(crate) fn display_range(&self, rope: &Rope) -> Range<usize> {
        let range = self.replace_range();
        let left = self.text.starts_with('\n') && rope.char_before(range.start) == Some('\r');
        let right = self.text.ends_with('\r') && rope.char_at(range.end) == Some('\n');
        usize::from(left)..self.text.len() - usize::from(right)
    }

    pub(crate) fn snapped_cursor(&self) -> Range<usize> {
        let start = fret_core::text::grapheme_floor(
            &self.text,
            self.cursor_utf8.start.min(self.text.len()),
        );
        if self.cursor_utf8.is_empty() {
            return start..start;
        }
        start
            ..fret_core::text::grapheme_ceil(&self.text, self.cursor_utf8.end.min(self.text.len()))
                .max(start)
    }

    pub(crate) fn snapped_range(&self, rope: &Rope, primary: SelectionRange) -> Range<usize> {
        let range = self.explicit_replace_range().unwrap_or_else(|| {
            if primary.from() == self.anchor_byte || primary.head == self.anchor_byte {
                primary.range()
            } else {
                self.anchor_byte..self.anchor_byte
            }
        });
        let start = rope.snap_grapheme_floor(range.start.min(rope.len_bytes()));
        if range.is_empty() {
            return start..start;
        }
        start
            ..rope
                .snap_grapheme_ceil(range.end.min(rope.len_bytes()))
                .max(start)
    }
}

/// Input parameters for constructing a bounded [`WindowedImeSnapshot`].
#[derive(Clone)]
pub struct WindowedImeRequest<'a> {
    rope: &'a Rope,
    doc_revision: u64,
    visible_bytes: Range<usize>,
    primary_selection: SelectionRange,
    caret_rect: Rect,
    preedit: Option<&'a ActivePreedit>,
    composition_rect: Option<Rect>,
    config: WindowedProjectionConfig,
}

impl<'a> WindowedImeRequest<'a> {
    /// Creates a bounded IME projection request over `rope`.
    #[must_use]
    pub fn new(rope: &'a Rope, doc_revision: u64, primary_selection: SelectionRange) -> Self {
        Self {
            rope,
            doc_revision,
            visible_bytes: 0..0,
            primary_selection,
            caret_rect: Rect::default(),
            preedit: None,
            composition_rect: None,
            config: WindowedProjectionConfig::default(),
        }
    }

    /// Sets the visible viewport byte window hint.
    #[must_use]
    pub fn with_visible_bytes(mut self, visible_bytes: Range<usize>) -> Self {
        self.visible_bytes = visible_bytes;
        self
    }

    /// Sets the surface-local primary caret anchor rectangle.
    #[must_use]
    pub const fn with_caret_rect(mut self, caret_rect: Rect) -> Self {
        self.caret_rect = caret_rect;
        self
    }

    /// Attaches an active IME preedit composition and optional composition rectangle.
    #[must_use]
    pub const fn with_preedit(
        mut self,
        preedit: Option<&'a ActivePreedit>,
        composition_rect: Option<Rect>,
    ) -> Self {
        self.preedit = preedit;
        self.composition_rect = composition_rect;
        self
    }

    /// Sets the bounded projection sizing configuration.
    #[must_use]
    pub const fn with_config(mut self, config: WindowedProjectionConfig) -> Self {
        self.config = config;
        self
    }
}

/// Bounded windowed IME snapshot exposing bidirectional `window <-> rope` byte and UTF-16
/// coordinate mapping, surrounding-text slicing, and composition anchor geometry.
#[derive(Clone, PartialEq)]
pub struct WindowedImeSnapshot {
    window_text: String,
    window_rope_bytes: Range<usize>,
    preedit_window_bytes: Option<Range<usize>>,
    pub(crate) preedit_ends_chunk: bool,
    preedit_replace_rope_bytes: Option<Range<usize>>,
    preedit_clip_start: usize,
    preedit_clipped: bool,
    selection_rope_bytes: Range<usize>,
    selection_window_bytes: Range<usize>,
    selection_anchor_window_byte: Option<usize>,
    selection_focus_window_byte: Option<usize>,
    selection_window_utf16: Utf16Range,
    caret_rect: Rect,
    composition_rect: Option<Rect>,
    marked_range_utf16: Option<Utf16Range>,
    doc_revision: u64,
}

/// A window edit either belongs to the base, lies inside marked text, or
/// encounters a seam. Only a complete mark can replace the original target.
pub(crate) enum CompositionDelta {
    Base(Range<usize>),
    Interior,
    Seam(Option<Range<usize>>),
}
struct WindowPlan<'a> {
    window_rope_bytes: Range<usize>,
    safe_selection: SelectionRange,
    replacement: Option<Range<usize>>,
    clipped_preedit_slice: &'a str,
    clipped_cursor: Range<usize>,
    preedit_clipped: bool,
    preedit_clip_start: usize,
}
impl<'a> WindowedImeRequest<'a> {
    pub(crate) fn origin(&self) -> usize {
        self.plan().window_rope_bytes.start
    }
    fn plan(&self) -> WindowPlan<'a> {
        let WindowedImeRequest {
            rope,
            visible_bytes,
            primary_selection,
            preedit,
            config,
            ..
        } = self.clone();
        let doc_len = rope.len_bytes();
        let budget = config.max_window_bytes;

        // Sanitize all caller-supplied byte coordinates up front (P1-06).
        let safe_anchor = rope.snap_grapheme_floor(primary_selection.anchor.min(doc_len));
        let safe_head = rope.snap_grapheme_floor(primary_selection.head.min(doc_len));
        let safe_selection = SelectionRange::new(safe_anchor, safe_head);

        let vis_start = rope.snap_grapheme_floor(visible_bytes.start.min(doc_len));
        let vis_end = rope
            .snap_grapheme_floor(visible_bytes.end.min(doc_len))
            .max(vis_start);
        let safe_visible = vis_start..vis_end;

        // Sanitize and clip preedit on extended grapheme boundaries when exceeding `budget` (P2-14).
        let (
            replacement,
            clipped_preedit_slice,
            clipped_cursor,
            preedit_clipped,
            preedit_clip_start,
        ) = if let Some(comp) = preedit {
            let range = comp.snapped_range(rope, primary_selection);
            let cursor = comp.snapped_cursor();
            if comp.text.len() <= budget {
                (Some(range), comp.text.as_str(), cursor, false, 0)
            } else {
                let directed = if comp.reversed {
                    [cursor.end, cursor.start]
                } else {
                    [cursor.start, cursor.end]
                };
                let clip_range = clipped_preedit_range(&comp.text, directed, budget);
                let local =
                    |at: usize| at.clamp(clip_range.start, clip_range.end) - clip_range.start;
                let rel_cur = local(cursor.start)..local(cursor.end);
                (
                    Some(range),
                    &comp.text[clip_range.clone()],
                    rel_cur,
                    true,
                    clip_range.start,
                )
            }
        } else {
            (None, "", 0..0, false, 0)
        };

        let preedit_len = clipped_preedit_slice.len();
        let rope_budget = budget.saturating_sub(preedit_len);
        // Budget only visible bytes. A large hidden selection must not consume the
        // surrounding-text allowance or force a proportional String allocation.

        // Only a true edge of the mark is contiguous with committed text.
        let window_rope_bytes = if preedit_clipped {
            let mut r = replacement.clone().unwrap();
            if preedit_clip_start == 0 {
                r.start = rope.snap_grapheme_ceil(r.start.saturating_sub(rope_budget));
            } else if preedit_clip_start + preedit_len == preedit.unwrap().text.len() {
                r.end = rope.snap_grapheme_floor(doc_len.min(r.end.saturating_add(rope_budget)));
            }
            r
        } else if let Some(r) = &replacement
            && !r.is_empty()
        {
            let after = doc_len - r.end;
            let left = r
                .start
                .min((rope_budget / 2).max(rope_budget.saturating_sub(after)));
            let start = rope.snap_grapheme_ceil(r.start - left);
            let right = after.min(rope_budget - (r.start - start));
            start..rope.snap_grapheme_floor(r.end + right)
        } else {
            let selection = replacement
                .as_ref()
                .map_or(safe_selection, |r| SelectionRange::caret(r.start));
            compute_bounded_window_bytes(rope, safe_visible, selection, rope_budget, config)
        };
        WindowPlan {
            window_rope_bytes,
            safe_selection,
            replacement,
            clipped_preedit_slice,
            clipped_cursor,
            preedit_clipped,
            preedit_clip_start,
        }
    }
}
impl WindowedImeSnapshot {
    /// Builds a bounded IME snapshot covering `visible_bytes` and `primary_selection` from `rope`
    /// without ever exceeding `config.max_window_bytes`, validating and snapping all boundaries
    /// cleanly to non-CRLF-splitting extended grapheme boundaries.
    #[must_use]
    pub fn project(request: WindowedImeRequest<'_>) -> Self {
        let WindowPlan {
            window_rope_bytes,
            safe_selection,
            replacement,
            clipped_preedit_slice,
            clipped_cursor,
            preedit_clipped,
            preedit_clip_start,
        } = request.plan();
        let WindowedImeRequest {
            rope,
            doc_revision,
            caret_rect,
            composition_rect,
            preedit,
            config,
            ..
        } = request;
        let preedit_len = clipped_preedit_slice.len();
        let budget = config.max_window_bytes;
        let replaced_bytes = replacement.as_ref().map_or(0, Range::len);
        let mut window_text =
            String::with_capacity(window_rope_bytes.len() - replaced_bytes + preedit_len);
        let mut preedit_window_bytes = None;
        let mut marked_range_utf16 = None;

        if let Some(r) = &replacement {
            let anchor = r.start;
            append_rope_slice_safe(rope, window_rope_bytes.start..anchor, &mut window_text);
            let p_start = window_text.len();
            let u16_start = window_text.encode_utf16().count();
            window_text.push_str(clipped_preedit_slice);
            let p_end = window_text.len();
            let u16_end = u16_start + clipped_preedit_slice.encode_utf16().count();
            append_rope_slice_safe(rope, r.end..window_rope_bytes.end, &mut window_text);
            preedit_window_bytes = Some(p_start..p_end);
            // Keep the exact splice for shaping, but expose the entire synthesized
            // CRLF to input methods. No OS caret may sit between its two scalars.
            marked_range_utf16 = Some(Utf16Range::new(
                u16_start - usize::from(is_crlf_interior(&window_text, p_start)),
                u16_end + usize::from(is_crlf_interior(&window_text, p_end)),
            ));
        } else {
            append_rope_slice_safe(rope, window_rope_bytes.clone(), &mut window_text);
        }

        debug_assert!(window_text.len() <= budget);

        let selection_rope_bytes = safe_selection.from()..safe_selection.to();

        // Directed (anchor, focus) offsets in window space (P2-15).
        let (anchor_win, focus_win) = if let Some(ref p_range) = preedit_window_bytes {
            let a = p_range.start + clipped_cursor.start.min(p_range.end - p_range.start);
            let f = p_range.start + clipped_cursor.end.min(p_range.end - p_range.start);
            let [anchor, focus] = normalize_splice_selection(
                &window_text,
                p_range.clone(),
                if preedit.is_some_and(|p| p.reversed) {
                    [f, a]
                } else {
                    [a, f]
                },
            );
            (Some(anchor), Some(focus))
        } else {
            let map = |byte| {
                (window_rope_bytes.start..=window_rope_bytes.end)
                    .contains(&byte)
                    .then(|| byte - window_rope_bytes.start)
            };
            (map(safe_selection.anchor), map(safe_selection.head))
        };

        let (win_sel_start, win_sel_end) = match (anchor_win, focus_win) {
            (Some(a), Some(f)) => (a.min(f), a.max(f)),
            (Some(a), None) => (a, a),
            (None, Some(f)) => (f, f),
            (None, None) => (0, 0),
        };

        let u16_sel_start = utf8_to_utf16(&window_text, win_sel_start);
        let u16_sel_end = utf8_to_utf16(&window_text, win_sel_end);

        let resolved_composition_rect =
            composition_rect.or_else(|| preedit_window_bytes.as_ref().map(|_| caret_rect));

        Self {
            window_text,
            window_rope_bytes,
            preedit_window_bytes,
            preedit_ends_chunk: false,
            preedit_replace_rope_bytes: replacement,
            preedit_clip_start,
            preedit_clipped,
            selection_rope_bytes,
            selection_window_bytes: win_sel_start..win_sel_end,
            selection_anchor_window_byte: anchor_win,
            selection_focus_window_byte: focus_win,
            selection_window_utf16: Utf16Range::new(u16_sel_start.0, u16_sel_end.0),
            caret_rect,
            composition_rect: resolved_composition_rect,
            marked_range_utf16,
            doc_revision,
        }
    }

    /// Bounded projected text slice (strictly guaranteed `len() <= config.max_window_bytes`).
    #[inline]
    #[must_use]
    pub fn window_text(&self) -> &str {
        &self.window_text
    }

    /// Half-open UTF-8 byte range in the full backing [`Rope`] represented by this window.
    #[inline]
    #[must_use]
    pub fn window_rope_bytes(&self) -> Range<usize> {
        self.window_rope_bytes.clone()
    }

    /// Window-relative UTF-8 byte range occupied by the spliced active preedit, if any.
    #[inline]
    #[must_use]
    pub fn preedit_window_bytes(&self) -> Option<Range<usize>> {
        self.preedit_window_bytes.clone()
    }

    /// Original snapped bytes hidden by the composition, even if no grapheme fits.
    #[must_use]
    pub fn preedit_replace_rope_bytes(&self) -> Option<Range<usize>> {
        self.preedit_replace_rope_bytes.clone()
    }

    /// Map a window byte to the full display, accounting for omitted mark bytes.
    pub fn window_to_display_byte(&self, byte: usize) -> Option<usize> {
        if !self.window_text.is_char_boundary(byte) {
            return None;
        }
        Some(self.window_rope_bytes.start + self.preedit_clip_start + byte)
    }
    /// Inverse for represented display stops. Omitted preedit bytes have no coordinate.
    pub fn display_to_window_byte(&self, byte: usize) -> Option<usize> {
        let local = byte.checked_sub(self.window_rope_bytes.start + self.preedit_clip_start)?;
        self.window_text.is_char_boundary(local).then_some(local)
    }
    /// Byte offset of the retained fragment in the full preedit.
    pub fn preedit_clip_start(&self) -> usize {
        self.preedit_clip_start
    }

    pub(crate) fn covers_document_end(&self, rope: &Rope) -> bool {
        self.window_rope_bytes.end == rope.len_bytes() && !self.preedit_clipped
    }

    /// Whether the active preedit text had to be clipped to fit within `max_window_bytes`.
    #[inline]
    #[must_use]
    pub const fn is_preedit_clipped(&self) -> bool {
        self.preedit_clipped
    }

    /// Primary selection range in full backing [`Rope`] byte coordinates.
    #[inline]
    #[must_use]
    pub fn selection_rope_bytes(&self) -> Range<usize> {
        self.selection_rope_bytes.clone()
    }

    /// Ordered primary selection range in window-relative UTF-8 byte coordinates.
    #[inline]
    #[must_use]
    pub fn selection_window_bytes(&self) -> Range<usize> {
        self.selection_window_bytes.clone()
    }

    /// Directed selection anchor offset in window-relative UTF-8 bytes, if inside the window.
    #[inline]
    #[must_use]
    pub const fn selection_anchor_window_byte(&self) -> Option<usize> {
        self.selection_anchor_window_byte
    }

    /// Directed selection focus (active caret) offset in window-relative UTF-8 bytes, if inside
    /// the window.
    #[inline]
    #[must_use]
    pub const fn selection_focus_window_byte(&self) -> Option<usize> {
        self.selection_focus_window_byte
    }

    /// Primary selection range in window-relative UTF-16 code units.
    #[inline]
    #[must_use]
    pub const fn selection_window_utf16(&self) -> Utf16Range {
        self.selection_window_utf16
    }

    /// Primary caret anchor rectangle in surface-local logical pixels.
    #[inline]
    #[must_use]
    pub const fn caret_rect(&self) -> Rect {
        self.caret_rect
    }

    /// Active IME composition bounding rectangle in surface-local logical pixels, if composing.
    #[inline]
    #[must_use]
    pub const fn composition_rect(&self) -> Option<Rect> {
        self.composition_rect
    }

    /// Marked preedit range in window-relative UTF-16 code units, if composing.
    #[inline]
    #[must_use]
    pub const fn marked_range_utf16(&self) -> Option<Utf16Range> {
        self.marked_range_utf16
    }

    /// Document revision this snapshot was projected from.
    #[inline]
    #[must_use]
    pub const fn doc_revision(&self) -> u64 {
        self.doc_revision
    }

    /// Maps a global `Rope` byte offset to a window-relative UTF-8 byte offset.
    /// The endpoints of a replacement map to the marked range. Hidden interior bytes
    /// have no corresponding position and return `None`.
    #[must_use]
    pub fn rope_byte_to_window_byte(&self, rope_byte: usize) -> Option<usize> {
        let window = &self.window_rope_bytes;
        if !(window.start..=window.end).contains(&rope_byte) {
            return None;
        }
        let mut win = rope_byte - window.start;
        if let (Some(pre), Some(range)) =
            (&self.preedit_window_bytes, &self.preedit_replace_rope_bytes)
        {
            if rope_byte > range.start {
                win = pre.end + rope_byte.checked_sub(range.end)?;
            }
            win = splice_boundary(&self.window_text, win, pre);
        }
        (self.window_text.is_char_boundary(win) && !is_crlf_interior(&self.window_text, win))
            .then_some(win)
    }

    pub(crate) fn mark_edge(&self, byte: usize, end: bool) -> usize {
        if !is_crlf_interior(&self.window_text, byte) {
            byte
        } else if end {
            byte - 1
        } else {
            byte + 1
        }
    }

    // Unlike OS marks, content runs exclude line terminators. Bias inward at
    // a joined CRLF, preserving the distinction between both sides of an insertion.
    pub(crate) fn run_edge(&self, byte: usize, end: bool) -> Option<usize> {
        if let (Some(pre), Some(range)) =
            (&self.preedit_window_bytes, &self.preedit_replace_rope_bytes)
        {
            if range.is_empty() && byte == range.start {
                let edge = if end { pre.start } else { pre.end };
                return Some(splice_boundary(&self.window_text, edge, pre));
            }
            if end && byte == range.end {
                return Some(self.mark_edge(pre.end, end));
            }
            if !end && byte == range.start {
                return Some(self.mark_edge(pre.start, end));
            }
        }
        self.rope_byte_to_window_byte(byte)
    }

    /// Maps a window-relative UTF-8 byte offset back to its global `Rope` byte offset.
    ///
    /// Rejects out-of-bounds, mid-UTF-8, and CRLF-interior (`\r|\n`) offsets cleanly.
    #[must_use]
    pub fn window_byte_to_rope_byte(&self, window_byte: usize) -> Option<usize> {
        if window_byte > self.window_text.len()
            || !self.window_text.is_char_boundary(window_byte)
            || is_crlf_interior(&self.window_text, window_byte)
        {
            return None;
        }
        if let Some(ref preedit) = self.preedit_window_bytes {
            let replaced = self.preedit_replace_rope_bytes.as_ref()?;
            if window_byte < preedit.start {
                return Some(self.window_rope_bytes.start + window_byte);
            }
            if window_byte < preedit.end {
                return Some(replaced.start);
            }
            return Some(replaced.end + (window_byte - preedit.end));
        }
        Some(self.window_rope_bytes.start + window_byte)
    }

    /// Maps a global `Rope` byte offset into a window-relative UTF-16 code-unit offset.
    #[must_use]
    pub fn rope_byte_to_window_utf16(&self, rope_byte: usize) -> Option<usize> {
        let win_byte = self.rope_byte_to_window_byte(rope_byte)?;
        Some(utf8_to_utf16(&self.window_text, win_byte).0)
    }

    /// Maps a window-relative UTF-16 code-unit offset back to its global `Rope` byte offset.
    ///
    /// Rejects offsets that exceed the window, split a UTF-16 surrogate pair, or split `\r\n`.
    #[must_use]
    pub fn window_utf16_to_rope_byte(&self, window_utf16: usize) -> Option<usize> {
        let win_byte = utf16_to_utf8(&self.window_text, WindowUtf16(window_utf16)).ok()?;
        self.window_byte_to_rope_byte(win_byte)
    }

    /// Maps a global `Rope` byte range to a window-relative [`Utf16Range`].
    #[must_use]
    pub fn rope_range_to_window_utf16(&self, range: Range<usize>) -> Option<Utf16Range> {
        if range.start > range.end {
            return None;
        }
        if self.preedit_replace_rope_bytes.as_ref() == Some(&range) {
            return self.marked_range_utf16;
        }
        let start = self.rope_byte_to_window_utf16(range.start)?;
        let end = self.rope_byte_to_window_utf16(range.end)?;
        Some(Utf16Range::new(start, end))
    }

    /// Translates a window-relative UTF-16 range (e.g. from OS IME or AccessKit) into a global
    /// `Rope` byte range.
    #[must_use]
    pub fn window_utf16_to_rope_range(&self, range: Utf16Range) -> Option<Range<usize>> {
        if range.start > range.end {
            return None;
        }
        let start = utf16_to_utf8(&self.window_text, WindowUtf16(range.start)).ok()?;
        let end = utf16_to_utf8(&self.window_text, WindowUtf16(range.end)).ok()?;
        self.translate_window_edit(start..end)
    }

    /// Translates a window-relative UTF-8 edit range into a global `Rope` byte range, rejecting
    /// invalid UTF-8 or CRLF-interior boundaries. Editing the exact mark targets the
    /// original selection, even if clipping collapsed both endpoints onto one byte.
    #[must_use]
    pub fn translate_window_edit(&self, window_range: Range<usize>) -> Option<Range<usize>> {
        match self.classify(window_range)? {
            CompositionDelta::Base(range) | CompositionDelta::Seam(Some(range)) => Some(range),
            CompositionDelta::Interior | CompositionDelta::Seam(None) => None,
        }
    }
    // At a splice joining two scalars into CRLF the two outer edges live on
    // different rows. Never advertise the interior as a native caret stop.
    pub(crate) fn joined_break_affinity(&self, at: usize) -> Option<crate::VisualAffinity> {
        let mark = self.preedit_window_bytes.as_ref()?;
        for edge in [mark.start, mark.end] {
            if is_crlf_interior(&self.window_text, edge) {
                if at == edge - 1 {
                    return Some(crate::VisualAffinity::Upstream);
                }
                if at == edge + 1 {
                    return Some(crate::VisualAffinity::Downstream);
                }
            }
        }
        None
    }
    // Follow the downstream preedit caret across visual lines. Only a separate
    // suffix paragraph would move the endpoint out of the caret's owner.
    pub(crate) fn resolve_endpoint<T>(
        &self,
        candidates: impl Iterator<Item = T>,
        byte: usize,
        fallback: VisualAffinity,
        range: impl Fn(&T) -> Range<usize>,
    ) -> Option<T> {
        let affinity =
            self.joined_break_affinity(byte)
                .unwrap_or(match &self.preedit_window_bytes {
                    Some(mark) if byte == mark.start => VisualAffinity::Downstream,
                    Some(mark) if byte == mark.end && self.preedit_ends_chunk => {
                        VisualAffinity::Upstream
                    }
                    Some(mark) if byte == mark.end => VisualAffinity::Downstream,
                    _ => fallback,
                });
        resolve_seam(candidates, byte, affinity, range)
    }
    fn classify(&self, r: Range<usize>) -> Option<CompositionDelta> {
        let start = self.window_byte_to_rope_byte(r.start)?;
        let end = self.window_byte_to_rope_byte(r.end)?;
        if r.start > r.end {
            return None;
        }
        if let Some(pre) = &self.preedit_window_bytes {
            let mark = pre.start - usize::from(is_crlf_interior(&self.window_text, pre.start))
                ..pre.end + usize::from(is_crlf_interior(&self.window_text, pre.end));
            if r == mark {
                return Some(CompositionDelta::Seam(self.preedit_replace_rope_bytes()));
            }
            if r.start >= mark.start
                && r.end <= mark.end
                && r.start != mark.end
                && r.end != mark.start
            {
                return Some(CompositionDelta::Interior);
            }
            if r.start < mark.end && r.end > mark.start {
                return Some(CompositionDelta::Seam(None));
            }
            if mark.is_empty() && r.end == mark.start {
                return Some(CompositionDelta::Base(
                    start..self.preedit_replace_rope_bytes.as_ref()?.start,
                ));
            }
        }
        Some(CompositionDelta::Base(start..end))
    }

    /// Returns a bounded IME surrounding-text slice `(slice, selection_start, selection_end)`
    /// centered around the current window selection on valid non-CRLF-splitting UTF-8 boundaries.
    #[must_use]
    pub fn surrounding_text(
        &self,
        before_bytes: usize,
        after_bytes: usize,
    ) -> (&str, usize, usize) {
        let sel_start = self.window_text.floor_char_boundary(
            self.selection_window_bytes
                .start
                .min(self.window_text.len()),
        );
        let sel_end = self
            .window_text
            .ceil_char_boundary(self.selection_window_bytes.end.min(self.window_text.len()))
            .max(sel_start);
        let mut slice_start = self
            .window_text
            .ceil_char_boundary(sel_start.saturating_sub(before_bytes))
            .min(sel_start);
        if is_crlf_interior(&self.window_text, slice_start) {
            slice_start = (slice_start + 1).min(sel_start);
        }
        let mut slice_end = self
            .window_text
            .floor_char_boundary(
                sel_end
                    .saturating_add(after_bytes)
                    .min(self.window_text.len()),
            )
            .max(sel_end);
        if is_crlf_interior(&self.window_text, slice_end) {
            slice_end = slice_end.saturating_sub(1).max(sel_end);
        }
        (
            &self.window_text[slice_start..slice_end],
            sel_start - slice_start,
            sel_end - slice_start,
        )
    }
}

/// AccessKit-ready shaped visual line/run descriptor inside a [`WindowedA11yProjection`].
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct WindowedTextRun {
    /// Zero-based logical line index in the backing [`Rope`].
    pub doc_line: usize,
    /// Zero-based soft-wrapped visual line index within `doc_line`.
    pub visual_line: usize,
    /// Half-open UTF-8 byte range inside [`WindowedImeSnapshot::window_text`].
    pub window_bytes: Range<usize>,
    /// Half-open UTF-8 byte range inside the full backing [`Rope`].
    pub rope_bytes: Range<usize>,
    /// Visual run bounding box in surface-local logical pixels.
    pub bounds: Rect,
    /// Reading direction of this run.
    pub direction: TextDirection,
    /// UTF-8 byte lengths per grapheme cluster in reading order (AccessKit `character_lengths`).
    pub character_lengths: Vec<u8>,
    /// Logical-pixel cluster leading positions relative to `bounds.x`.
    pub character_positions: Vec<f32>,
    /// Logical-pixel cluster advance widths matching `character_lengths`.
    pub character_widths: Vec<f32>,
    /// Cluster indices where words begin (AccessKit `word_lengths` source).
    pub word_starts: Vec<u8>,
    /// Whether this run terminates with a hard line break.
    pub hard_break: bool,
}

/// Complete bounded IME + AccessKit `TextRun` projection covering only the visible viewport and
/// active selection neighborhood (`O(viewport)` memory and time).
#[derive(Clone, PartialEq)]
pub struct WindowedA11yProjection {
    ime: WindowedImeSnapshot,
    runs: Vec<WindowedTextRun>,
    anchor_run_index: Option<usize>,
    focus_run_index: Option<usize>,
}

impl WindowedA11yProjection {
    /// Constructs a windowed accessibility projection from an IME snapshot and shaped runs,
    /// preserving directed `(anchor, focus)` run indices and returning `None` for any unprojected
    /// endpoint.
    #[must_use]
    pub fn new(ime: WindowedImeSnapshot, runs: Vec<WindowedTextRun>) -> Self {
        let endpoint = |byte| {
            ime.resolve_endpoint(0..runs.len(), byte, VisualAffinity::Downstream, |&i| {
                runs[i].window_bytes.clone()
            })
        };
        let anchor_run_index = ime.selection_anchor_window_byte().and_then(endpoint);
        let focus_run_index = ime.selection_focus_window_byte().and_then(endpoint);
        Self {
            ime,
            runs,
            anchor_run_index,
            focus_run_index,
        }
    }

    /// Borrows the paired bounded [`WindowedImeSnapshot`].
    #[inline]
    #[must_use]
    pub fn ime(&self) -> &WindowedImeSnapshot {
        &self.ime
    }

    /// Borrows the bounded AccessKit-ready [`WindowedTextRun`] slice.
    #[inline]
    #[must_use]
    pub fn runs(&self) -> &[WindowedTextRun] {
        &self.runs
    }

    /// Index into [`Self::runs`] containing the directed selection anchor, or `None` if unprojected.
    #[inline]
    #[must_use]
    pub const fn anchor_run_index(&self) -> Option<usize> {
        self.anchor_run_index
    }

    /// Index into [`Self::runs`] containing the directed selection focus, or `None` if unprojected.
    #[inline]
    #[must_use]
    pub const fn focus_run_index(&self) -> Option<usize> {
        self.focus_run_index
    }
}

fn append_rope_slice_safe(rope: &Rope, range: Range<usize>, out: &mut String) {
    if range.start >= range.end {
        return;
    }
    let s = rope.snap_boundary_ceil(range.start.min(rope.len_bytes()));
    let e = rope.snap_boundary_floor(range.end.min(rope.len_bytes()));
    if s < e
        && let Ok(slice) = rope.slice(s..e)
    {
        slice.append_to(out);
    }
}

/// Contiguous grapheme-aligned fragment around the directed focus, in bytes.
pub fn clipped_preedit_range(
    text: &str,
    [anchor, focus]: [usize; 2],
    budget: usize,
) -> Range<usize> {
    let focus = fret_core::text::grapheme_floor(text, focus.min(text.len()));
    let anchor = anchor.min(text.len());
    if budget == 0 || text.is_empty() {
        return focus..focus;
    }
    let half = budget / 2;
    let mut raw_start = focus.saturating_sub(half);
    if anchor.abs_diff(focus) <= budget {
        raw_start = raw_start.clamp(anchor.max(focus).saturating_sub(budget), anchor.min(focus));
    }
    let raw_end = raw_start.saturating_add(budget).min(text.len());
    let raw_start = raw_end.saturating_sub(budget);
    let mut start = fret_core::text::grapheme_ceil(text, raw_start);
    let mut end = fret_core::text::grapheme_floor(text, raw_end);
    if start >= end {
        let g_start = fret_core::text::grapheme_floor(text, focus);
        let g_end = fret_core::text::next_grapheme_boundary(text, g_start);
        if g_end.saturating_sub(g_start) <= budget {
            start = g_start;
            end = g_end;
        } else {
            return g_start..g_start;
        }
    }
    start..end
}

/// Computes a bounded `Rope` byte range `<= budget` that prioritizes covering `primary_selection`
/// (with padding) and `visible_bytes`, snapped cleanly to non-CRLF-splitting grapheme boundaries.
pub(crate) fn compute_bounded_window_bytes(
    rope: &Rope,
    visible_bytes: Range<usize>,
    primary_selection: SelectionRange,
    budget: usize,
    config: WindowedProjectionConfig,
) -> Range<usize> {
    let doc_len = rope.len_bytes();
    if doc_len == 0 || budget == 0 {
        let anchor = rope.snap_grapheme_floor(primary_selection.head.min(doc_len));
        return anchor..anchor;
    }
    if doc_len <= budget {
        return 0..doc_len;
    }

    let head = primary_selection.head.min(doc_len);
    let sel_from = primary_selection.from().min(doc_len);
    let sel_to = primary_selection.to().min(doc_len);
    let pad = config.selection_padding_bytes.min(budget / 2);

    let vis_start = visible_bytes.start.min(doc_len);
    let vis_end = visible_bytes.end.min(doc_len).max(vis_start);

    let sel_lo = sel_from.saturating_sub(pad);
    let sel_hi = sel_to.saturating_add(pad).min(doc_len);
    let union_start = if vis_start < vis_end {
        vis_start.min(sel_lo)
    } else {
        sel_lo
    };
    let union_end = if vis_start < vis_end {
        vis_end.max(sel_hi)
    } else {
        sel_hi
    };

    // Reserve both endpoints before spending space on padding. Only a
    // selection larger than the whole window must collapse to its focus.
    let required = if union_end - union_start <= budget {
        union_start..union_end
    } else if sel_to - sel_from <= budget {
        sel_from..sel_to
    } else {
        head..head
    };
    let left = (budget - required.len()) / 2;
    let raw_start = required.start.saturating_sub(left).min(doc_len - budget);
    let raw_end = raw_start + budget;

    let mut start = rope.snap_grapheme_ceil(raw_start);
    let mut end = rope.snap_grapheme_floor(raw_end);
    if start > end {
        let snapped_head = rope.snap_grapheme_floor(head);
        start = snapped_head;
        end = snapped_head;
    }
    debug_assert!(end - start <= budget);
    start..end
}

/// Snap directed UTF-8 endpoints on the assembled display text. A synthesized
/// CRLF belongs to the outside edge of the splice, including an empty splice.
pub fn normalize_splice_selection(
    text: &str,
    splice: Range<usize>,
    [a, b]: [usize; 2],
) -> [usize; 2] {
    let start = fret_core::text::grapheme_floor(text, splice_boundary(text, a.min(b), &splice));
    let end = if a == b {
        start
    } else {
        fret_core::text::grapheme_ceil(text, splice_boundary(text, a.max(b), &splice))
    };
    if a > b { [end, start] } else { [start, end] }
}

fn splice_boundary(text: &str, byte: usize, splice: &Range<usize>) -> usize {
    if !is_crlf_interior(text, byte) {
        byte
    } else if byte == splice.end {
        byte + 1
    } else if byte == splice.start {
        byte - 1
    } else {
        byte
    }
}

#[inline]
pub(crate) fn is_crlf_interior(text: &str, byte: usize) -> bool {
    let b = text.as_bytes();
    byte > 0 && byte < b.len() && b[byte - 1] == b'\r' && b[byte] == b'\n'
}

#[inline]
fn utf8_to_utf16(text: &str, byte_offset: usize) -> WindowUtf16 {
    let clamped = text.floor_char_boundary(byte_offset.min(text.len()));
    WindowUtf16(text[..clamped].encode_utf16().count())
}

pub(crate) fn utf16_to_utf8(
    text: &str,
    WindowUtf16(units): WindowUtf16,
) -> Result<usize, fret_core::text::target::TextInputError> {
    let mut at = 0;
    for (byte, ch) in text.char_indices() {
        if at == units {
            return Ok(byte);
        }
        at += ch.len_utf16();
        if at > units {
            return Err(fret_core::text::target::TextInputError::InvalidBoundary);
        }
    }
    (at == units)
        .then_some(text.len())
        .ok_or(fret_core::text::target::TextInputError::OutOfWindow)
}

/// Computes `word_starts` cluster indices for a run string matching AccessKit word boundaries.
pub(crate) fn compute_cluster_word_starts(run_text: &str, lengths: &[u8]) -> Vec<u8> {
    let mut starts = Vec::new();
    let mut byte = 0usize;
    let mut prev_word = false;
    for (cluster_idx, &len) in lengths.iter().enumerate() {
        let len = usize::from(len);
        let first_ch = run_text
            .get(byte..byte.saturating_add(len))
            .and_then(|s| s.chars().next());
        let curr_word = first_ch.is_some_and(is_word_char);
        if curr_word && !prev_word && cluster_idx <= usize::from(u8::MAX) {
            starts.push(cluster_idx as u8);
        }
        prev_word = curr_word;
        byte = byte.saturating_add(len);
    }
    starts
}

impl std::fmt::Debug for ActivePreedit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ActivePreedit { <redacted> }")
    }
}

impl std::fmt::Debug for WindowedImeRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowedImeRequest { <redacted> }")
    }
}

impl std::fmt::Debug for WindowedImeSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowedImeSnapshot { <redacted> }")
    }
}

impl std::fmt::Debug for WindowedA11yProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowedA11yProjection { <redacted> }")
    }
}
