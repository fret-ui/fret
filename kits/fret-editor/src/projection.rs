//! Bounded windowed IME (`Windows TSF` / macOS `NSTextInputClient`) and AccessKit `TextRun`
//! projection over large [`Rope`] documents.
//!
//! Projects ONLY a bounded UTF-8 byte window (default `16 KiB`) covering the visible viewport
//! and active selection neighborhood, keeping memory and CPU cost strictly `O(viewport)` even
//! on `100,000+`-line documents (ADR-0030).

use std::ops::Range;

use fret_core::text::{TextDirection, Utf16Range};
use fret_render::Rect;

use crate::{
    Rope, SelectionRange,
    selection::{is_word_char, snap_grapheme_ceil_rope, snap_grapheme_floor_rope},
};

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
    /// Upper bound on emitted [`WindowedTextRun`] descriptors.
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

    #[inline]
    pub(crate) fn effective_max_bytes(self) -> usize {
        self.max_window_bytes.max(16)
    }
}

/// Active OS IME composition (preedit) attached to the editor surface without committing to the
/// backing [`Rope`] until the IME finalizes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActivePreedit {
    /// Document UTF-8 byte offset where the active composition is anchored.
    pub anchor_byte: usize,
    /// Uncommitted composition text displayed inline with an underline.
    pub text: String,
    /// Highlighted subrange within [`Self::text`] (UTF-8 byte offsets).
    pub cursor_utf8: Range<usize>,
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
            text,
            cursor_utf8: start..end,
        }
    }
}

/// Bounded windowed IME snapshot exposing bidirectional `window <-> rope` byte and UTF-16
/// coordinate mapping, surrounding-text slicing, and composition anchor geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowedImeSnapshot {
    window_text: String,
    window_rope_bytes: Range<usize>,
    preedit_window_bytes: Option<Range<usize>>,
    preedit_anchor_rope_byte: Option<usize>,
    selection_rope_bytes: Range<usize>,
    selection_window_bytes: Range<usize>,
    selection_window_utf16: Utf16Range,
    caret_rect: Rect,
    composition_rect: Option<Rect>,
    marked_range_utf16: Option<Utf16Range>,
    doc_revision: u64,
}

/// Input parameters for constructing a bounded [`WindowedImeSnapshot`].
#[derive(Debug, Clone)]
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

impl WindowedImeSnapshot {
    /// Builds a bounded IME snapshot covering `visible_bytes` and `primary_selection` from `rope`
    /// without ever reading more than `config.max_window_bytes` bytes.
    #[must_use]
    pub fn project(request: WindowedImeRequest<'_>) -> Self {
        let WindowedImeRequest {
            rope,
            doc_revision,
            visible_bytes,
            primary_selection,
            caret_rect,
            preedit,
            composition_rect,
            config,
        } = request;
        let budget = config.effective_max_bytes();
        let preedit_len = preedit.map_or(0, |p| p.text.len()).min(budget);
        let rope_budget = budget.saturating_sub(preedit_len);
        let window_rope_bytes = compute_bounded_window_bytes(
            rope,
            visible_bytes,
            primary_selection,
            rope_budget,
            config,
        );

        let mut window_text = String::with_capacity(
            (window_rope_bytes.end - window_rope_bytes.start).saturating_add(preedit_len),
        );

        let mut preedit_window_bytes = None;
        let mut preedit_anchor_rope_byte = None;
        let mut marked_range_utf16 = None;

        if let Some(comp) = preedit
            && !comp.text.is_empty()
            && comp.anchor_byte >= window_rope_bytes.start
            && comp.anchor_byte <= window_rope_bytes.end
            && preedit_len == comp.text.len()
        {
            if let Ok(before) = rope.slice(window_rope_bytes.start..comp.anchor_byte) {
                before.append_to(&mut window_text);
            }
            let p_start = window_text.len();
            let u16_start = window_text.encode_utf16().count();
            window_text.push_str(&comp.text);
            let p_end = window_text.len();
            let u16_end = u16_start + comp.text.encode_utf16().count();
            if let Ok(after) = rope.slice(comp.anchor_byte..window_rope_bytes.end) {
                after.append_to(&mut window_text);
            }
            preedit_window_bytes = Some(p_start..p_end);
            preedit_anchor_rope_byte = Some(comp.anchor_byte);
            marked_range_utf16 = Some(Utf16Range::new(u16_start, u16_end));
        } else if let Ok(slice) = rope.slice(window_rope_bytes.clone()) {
            slice.append_to(&mut window_text);
        }

        let sel_from = primary_selection.from().min(rope.len_bytes());
        let sel_to = primary_selection.to().min(rope.len_bytes());
        let selection_rope_bytes = sel_from..sel_to;

        let win_sel_start = if let Some(ref p_range) = preedit_window_bytes
            && let Some(comp) = preedit
        {
            p_range.start + comp.cursor_utf8.start.min(comp.text.len())
        } else {
            map_rope_to_window_raw(sel_from, &window_rope_bytes, &preedit_window_bytes).unwrap_or(0)
        };
        let win_sel_end = if let Some(ref p_range) = preedit_window_bytes
            && let Some(comp) = preedit
        {
            p_range.start + comp.cursor_utf8.end.min(comp.text.len())
        } else {
            map_rope_to_window_raw(sel_to, &window_rope_bytes, &preedit_window_bytes)
                .unwrap_or(win_sel_start)
                .max(win_sel_start)
        };

        let u16_sel_start = utf8_to_utf16(&window_text, win_sel_start);
        let u16_sel_end = utf8_to_utf16(&window_text, win_sel_end);

        Self {
            window_text,
            window_rope_bytes,
            preedit_window_bytes,
            preedit_anchor_rope_byte,
            selection_rope_bytes,
            selection_window_bytes: win_sel_start..win_sel_end,
            selection_window_utf16: Utf16Range::new(u16_sel_start, u16_sel_end),
            caret_rect,
            composition_rect: composition_rect.or_else(|| preedit.map(|_| caret_rect)),
            marked_range_utf16,
            doc_revision,
        }
    }

    /// Bounded projected text slice (guaranteed `len() <= max_window_bytes`).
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

    /// Primary selection range in full backing [`Rope`] byte coordinates.
    #[inline]
    #[must_use]
    pub fn selection_rope_bytes(&self) -> Range<usize> {
        self.selection_rope_bytes.clone()
    }

    /// Primary selection range in window-relative UTF-8 byte coordinates.
    #[inline]
    #[must_use]
    pub fn selection_window_bytes(&self) -> Range<usize> {
        self.selection_window_bytes.clone()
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
    #[must_use]
    pub fn rope_byte_to_window_byte(&self, rope_byte: usize) -> Option<usize> {
        let win = map_rope_to_window_raw(
            rope_byte,
            &self.window_rope_bytes,
            &self.preedit_window_bytes,
        )?;
        self.window_text.is_char_boundary(win).then_some(win)
    }

    /// Maps a window-relative UTF-8 byte offset back to its global `Rope` byte offset.
    #[must_use]
    pub fn window_byte_to_rope_byte(&self, window_byte: usize) -> Option<usize> {
        if window_byte > self.window_text.len() || !self.window_text.is_char_boundary(window_byte) {
            return None;
        }
        if let Some(ref preedit) = self.preedit_window_bytes {
            let anchor = self.preedit_anchor_rope_byte?;
            if window_byte < preedit.start {
                return Some(self.window_rope_bytes.start + window_byte);
            }
            if window_byte <= preedit.end {
                return Some(anchor);
            }
            let preedit_len = preedit.end - preedit.start;
            return Some(self.window_rope_bytes.start + (window_byte - preedit_len));
        }
        Some(self.window_rope_bytes.start + window_byte)
    }

    /// Maps a global `Rope` byte offset into a window-relative UTF-16 code-unit offset.
    #[must_use]
    pub fn rope_byte_to_window_utf16(&self, rope_byte: usize) -> Option<usize> {
        let win_byte = self.rope_byte_to_window_byte(rope_byte)?;
        Some(utf8_to_utf16(&self.window_text, win_byte))
    }

    /// Maps a window-relative UTF-16 code-unit offset back to its global `Rope` byte offset.
    ///
    /// Rejects offsets that exceed the window or split a UTF-16 surrogate pair.
    #[must_use]
    pub fn window_utf16_to_rope_byte(&self, window_utf16: usize) -> Option<usize> {
        let win_byte = utf16_to_utf8(&self.window_text, window_utf16)?;
        self.window_byte_to_rope_byte(win_byte)
    }

    /// Maps a global `Rope` byte range to a window-relative [`Utf16Range`].
    #[must_use]
    pub fn rope_range_to_window_utf16(&self, range: Range<usize>) -> Option<Utf16Range> {
        if range.start > range.end {
            return None;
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
        let start = self.window_utf16_to_rope_byte(range.start)?;
        let end = self.window_utf16_to_rope_byte(range.end)?;
        (start <= end).then_some(start..end)
    }

    /// Translates a window-relative UTF-8 edit range into a global `Rope` byte range.
    #[must_use]
    pub fn translate_window_edit(&self, window_range: Range<usize>) -> Option<Range<usize>> {
        if window_range.start > window_range.end {
            return None;
        }
        let start = self.window_byte_to_rope_byte(window_range.start)?;
        let end = self.window_byte_to_rope_byte(window_range.end)?;
        (start <= end).then_some(start..end)
    }

    /// Returns a bounded IME surrounding-text slice `(slice, selection_start, selection_end)`
    /// centered around the current window selection on valid UTF-8 boundaries.
    #[must_use]
    pub fn surrounding_text(
        &self,
        before_bytes: usize,
        after_bytes: usize,
    ) -> (&str, usize, usize) {
        let sel_start = self
            .selection_window_bytes
            .start
            .min(self.window_text.len());
        let sel_end = self
            .selection_window_bytes
            .end
            .min(self.window_text.len())
            .max(sel_start);
        let slice_start = self
            .window_text
            .ceil_char_boundary(sel_start.saturating_sub(before_bytes))
            .min(sel_start);
        let slice_end = self
            .window_text
            .floor_char_boundary(
                sel_end
                    .saturating_add(after_bytes)
                    .min(self.window_text.len()),
            )
            .max(sel_end);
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
#[derive(Debug, Clone, PartialEq)]
pub struct WindowedA11yProjection {
    ime: WindowedImeSnapshot,
    runs: Vec<WindowedTextRun>,
    anchor_run_index: Option<usize>,
    focus_run_index: Option<usize>,
}

impl WindowedA11yProjection {
    /// Constructs a windowed accessibility projection from an IME snapshot and shaped runs.
    #[must_use]
    pub fn new(ime: WindowedImeSnapshot, runs: Vec<WindowedTextRun>) -> Self {
        let sel = ime.selection_window_bytes();
        let anchor_run_index = find_run_containing(&runs, sel.start);
        let focus_run_index = find_run_containing(&runs, sel.end);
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

    /// Index into [`Self::runs`] containing the selection anchor, if visible in the window.
    #[inline]
    #[must_use]
    pub const fn anchor_run_index(&self) -> Option<usize> {
        self.anchor_run_index
    }

    /// Index into [`Self::runs`] containing the selection focus, if visible in the window.
    #[inline]
    #[must_use]
    pub const fn focus_run_index(&self) -> Option<usize> {
        self.focus_run_index
    }
}

fn find_run_containing(runs: &[WindowedTextRun], window_byte: usize) -> Option<usize> {
    if runs.is_empty() {
        return None;
    }
    runs.iter()
        .position(|run| {
            window_byte >= run.window_bytes.start && window_byte <= run.window_bytes.end
        })
        .or_else(|| {
            let idx = runs.partition_point(|run| run.window_bytes.end < window_byte);
            Some(idx.min(runs.len() - 1))
        })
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
        let anchor = snap_grapheme_floor_rope(rope, primary_selection.head.min(doc_len));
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

    // Preferred union of visible viewport + padded selection neighborhood.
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

    let (raw_start, raw_end) = if union_end.saturating_sub(union_start) <= budget {
        // Expand symmetrically within budget while remaining anchored to union.
        let extra = budget - (union_end - union_start);
        let half = extra / 2;
        let s = union_start.saturating_sub(half);
        let e = s.saturating_add(budget).min(doc_len);
        let s = e.saturating_sub(budget);
        (s, e)
    } else {
        // Union exceeds budget (e.g. caret scrolled far away from viewport or ultra-long lines).
        // Anchor firmly around primary caret / selection so IME always covers the active caret.
        let half = budget / 2;
        let s = head.saturating_sub(half);
        let e = s.saturating_add(budget).min(doc_len);
        let s = e.saturating_sub(budget);
        (s, e)
    };

    // Snap inward so `end - start <= budget` ALWAYS holds even with multi-byte graphemes or CRLF!
    let mut start = snap_grapheme_ceil_rope(rope, raw_start);
    let mut end = snap_grapheme_floor_rope(rope, raw_end);
    if start > end {
        let snapped_head = snap_grapheme_floor_rope(rope, head);
        start = snapped_head;
        end = snapped_head;
    }
    debug_assert!(end - start <= budget);
    start..end
}

fn map_rope_to_window_raw(
    rope_byte: usize,
    window_rope_bytes: &Range<usize>,
    preedit_window_bytes: &Option<Range<usize>>,
) -> Option<usize> {
    if rope_byte < window_rope_bytes.start || rope_byte > window_rope_bytes.end {
        return None;
    }
    let rel = rope_byte - window_rope_bytes.start;
    if let Some(preedit) = preedit_window_bytes
        && rel > preedit.start
    {
        return Some(rel + (preedit.end - preedit.start));
    }
    Some(rel)
}

#[inline]
fn utf8_to_utf16(text: &str, byte_offset: usize) -> usize {
    let clamped = text.floor_char_boundary(byte_offset.min(text.len()));
    text[..clamped].encode_utf16().count()
}

fn utf16_to_utf8(text: &str, target_u16: usize) -> Option<usize> {
    let mut u16_acc = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_acc == target_u16 {
            return Some(byte_idx);
        }
        let w = ch.len_utf16();
        if u16_acc + w > target_u16 {
            // Landed inside a surrogate pair.
            return None;
        }
        u16_acc += w;
    }
    (u16_acc == target_u16).then_some(text.len())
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
