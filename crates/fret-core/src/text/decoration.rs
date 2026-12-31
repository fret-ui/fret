//! Paint-only sparse text decoration overlays (`0 B/node` when unused).
//!
//! Updating a node's [`TextDecorationOverlay`] via [`UiTree::update_text_decorations`]
//! marks only [`DirtyFlags::PAINT`], never invalidating Parley shaping or Taffy layout.

use crate::tree::NodeCapabilities as Caps;
use std::{
    hash::{Hash, Hasher},
    ops::Range,
    sync::{Arc, LazyLock},
};

static EMPTY_ARC_STR: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));

use fret_render::Color;
use rustc_hash::FxHasher;

use super::TextDecorationStyle;
use crate::{DirtyFlags, NodeId, UiTree};

/// Paint-only span decoration covering a UTF-8 source byte range inside a text node.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct MarkDecoration {
    /// Half-open UTF-8 source byte range in the text node.
    pub range: Range<usize>,
    /// Optional foreground ink override for glyphs in this range.
    pub foreground: Option<Color>,
    /// Optional background highlight painted behind glyphs in this range.
    pub background: Option<Color>,
    /// Optional underline style painted under glyphs in this range.
    pub underline: Option<TextDecorationStyle>,
    /// Underline color override. Falls back to [`Self::foreground`] or the node foreground.
    pub underline_color: Option<Color>,
    /// Optional underline thickness override in logical pixels.
    pub underline_thickness: Option<f32>,
    /// Optional wave wavelength or dot/dash period override in logical pixels.
    pub underline_wavelength: Option<f32>,
}

impl MarkDecoration {
    /// Creates a mark covering `range` with default unset visual overrides.
    #[must_use]
    pub fn new(range: Range<usize>) -> Self {
        Self {
            range,
            ..Self::default()
        }
    }

    /// Configures the mark using a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Returns whether this mark paints any visible visual property.
    #[must_use]
    pub fn has_paint(&self) -> bool {
        !self.range.is_empty()
            && (self.foreground.is_some()
                || self.background.is_some_and(|c| c.a > 0.0)
                || self.underline.is_some())
    }
}

/// Paint-only full-width logical line highlight and optional left-edge gutter accent.
///
/// Anchored by UTF-8 source byte offset (with an optional explicit logical line byte end)
/// rather than a visual line index so soft-wrapped continuations of the same logical line
/// receive a continuous background and gutter stripe.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct LineDecoration {
    /// UTF-8 source byte offset inside the target logical line.
    pub byte_offset: usize,
    /// Optional explicit end byte offset (`>= byte_offset`) of the target logical line.
    /// When `None`, the renderer resolves the logical line boundaries (`\n` / `\r\n`) around
    /// [`Self::byte_offset`] from the text node's source string.
    pub byte_end: Option<usize>,
    /// Optional full-width background fill painted behind the line.
    pub background: Option<Color>,
    /// Optional accent stripe painted along the leading edge of the line.
    pub gutter_accent: Option<Color>,
    /// Width of the accent stripe in logical pixels. Non-positive values default to `2.0`.
    pub gutter_accent_width: f32,
}

impl LineDecoration {
    /// Creates a line decoration anchored at `byte_offset` (highlighting every soft-wrapped
    /// visual line belonging to the logical line containing `byte_offset`).
    #[must_use]
    pub fn new(byte_offset: usize) -> Self {
        Self {
            byte_offset,
            ..Self::default()
        }
    }

    /// Creates a line decoration covering the explicit logical line source byte `range`.
    #[must_use]
    pub fn for_range(range: Range<usize>) -> Self {
        Self {
            byte_offset: range.start,
            byte_end: Some(range.end.max(range.start)),
            ..Self::default()
        }
    }

    /// Configures the line decoration using a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Returns the resolved positive gutter accent width in logical pixels.
    #[must_use]
    pub fn resolved_accent_width(self) -> f32 {
        if self.gutter_accent_width.is_finite() && self.gutter_accent_width > 0.0 {
            self.gutter_accent_width
        } else {
            2.0
        }
    }
}

/// Paint-only ghost/inlay chip anchored at a UTF-8 source byte offset without mutating text.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct InlayDecoration {
    /// UTF-8 source byte anchor inside the text node.
    pub byte_offset: usize,
    /// Shared hint label text (`Arc<str>` enables `0 B` cloning during viewport projection).
    pub label: Arc<str>,
    /// Muted pill background fill.
    pub fill: Color,
    /// Subtle pill border stroke (`a == 0` omits the border).
    pub border: Color,
    /// Foreground color of the hint glyphs.
    pub ink: Color,
    /// Corner radius in logical pixels.
    pub radius: f32,
    /// Preferred side relative to the anchor (`< 0` before, `>= 0` after).
    pub side: i8,
}

impl Default for InlayDecoration {
    fn default() -> Self {
        Self {
            byte_offset: 0,
            label: Arc::clone(&EMPTY_ARC_STR),
            fill: Color::TRANSPARENT,
            border: Color::TRANSPARENT,
            ink: Color::WHITE,
            radius: 3.0,
            side: 1,
        }
    }
}

impl InlayDecoration {
    /// Creates an inlay chip anchored at `byte_offset` with shared `label`.
    #[must_use]
    pub fn new(byte_offset: usize, label: impl Into<Arc<str>>) -> Self {
        Self {
            byte_offset,
            label: label.into(),
            fill: Color::TRANSPARENT,
            border: Color::TRANSPARENT,
            ink: Color::WHITE,
            radius: 3.0,
            side: 1,
        }
    }

    /// Configures the inlay chip using a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

/// Reusable, capacity-preserving container for paint-only text decorations on one node.
///
/// Stored sparsely on [`UiTree`] so undecorated text nodes incur `0 B/node` overhead.
/// Clearing and refilling via [`UiTree::update_text_decorations`] preserves backing vector
/// capacities for `0 B` steady-state cursor moves and viewport scrolls.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextDecorationOverlay {
    marks: Vec<MarkDecoration>,
    max_mark_end: Vec<usize>,
    lines: Vec<LineDecoration>,
    inlays: Vec<InlayDecoration>,
    has_foreground_marks: bool,
    has_background_marks: bool,
    has_underline_marks: bool,
}

impl TextDecorationOverlay {
    /// Creates an empty overlay with zero allocated capacity.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether the overlay contains no marks, line highlights, or inlay chips.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.marks.is_empty() && self.lines.is_empty() && self.inlays.is_empty()
    }

    /// Clears all decorations while preserving allocated capacities for reuse.
    pub fn clear(&mut self) {
        self.marks.clear();
        self.max_mark_end.clear();
        self.lines.clear();
        self.inlays.clear();
        self.has_foreground_marks = false;
        self.has_background_marks = false;
        self.has_underline_marks = false;
    }

    /// Borrows the normalized mark spans sorted by `(range.start, range.end)`.
    #[must_use]
    pub fn marks(&self) -> &[MarkDecoration] {
        &self.marks
    }

    /// Borrows the normalized line decorations sorted by `(byte_offset, byte_end)`.
    #[must_use]
    pub fn lines(&self) -> &[LineDecoration] {
        &self.lines
    }

    /// Borrows the normalized inlay decorations sorted by `(byte_offset, side)`.
    #[must_use]
    pub fn inlays(&self) -> &[InlayDecoration] {
        &self.inlays
    }

    #[inline]
    pub(crate) fn has_foreground_marks(&self) -> bool {
        self.has_foreground_marks
    }

    #[inline]
    pub(crate) fn has_background_marks(&self) -> bool {
        self.has_background_marks
    }

    #[inline]
    pub(crate) fn has_underline_marks(&self) -> bool {
        self.has_underline_marks
    }

    /// Appends a mark decoration. Ignored if empty or lacking any paint property.
    pub fn push_mark(&mut self, mark: MarkDecoration) {
        if mark.has_paint() {
            self.marks.push(mark);
        }
    }

    /// Appends a line decoration. Ignored if both background and gutter accent are absent.
    pub fn push_line(&mut self, line: LineDecoration) {
        if line.background.is_some_and(|c| c.a > 0.0)
            || line.gutter_accent.is_some_and(|c| c.a > 0.0)
        {
            self.lines.push(line);
        }
    }

    /// Appends an inlay decoration. Ignored if its label is empty.
    pub fn push_inlay(&mut self, inlay: InlayDecoration) {
        if !inlay.label.is_empty() {
            self.inlays.push(inlay);
        }
    }

    /// Ensures sorted order and prefix-max search index in place without allocating when warmed.
    pub(crate) fn normalize(&mut self) {
        if !self
            .marks
            .is_sorted_by_key(|mark| (mark.range.start, mark.range.end))
        {
            self.marks
                .sort_unstable_by_key(|mark| (mark.range.start, mark.range.end));
        }
        self.max_mark_end.clear();
        let mut running_max = 0usize;
        let mut has_fg = false;
        let mut has_bg = false;
        let mut has_ul = false;
        for mark in &self.marks {
            running_max = running_max.max(mark.range.end);
            self.max_mark_end.push(running_max);
            has_fg |= mark.foreground.is_some();
            has_bg |= mark.background.is_some_and(|c| c.a > 0.0);
            has_ul |= mark.underline.is_some();
        }
        self.has_foreground_marks = has_fg;
        self.has_background_marks = has_bg;
        self.has_underline_marks = has_ul;
        if !self
            .lines
            .is_sorted_by_key(|line| (line.byte_offset, line.byte_end.unwrap_or(usize::MAX)))
        {
            self.lines.sort_unstable_by_key(|line| {
                (line.byte_offset, line.byte_end.unwrap_or(usize::MAX))
            });
        }
        if !self
            .inlays
            .is_sorted_by_key(|inlay| (inlay.byte_offset, inlay.side))
        {
            self.inlays
                .sort_unstable_by_key(|inlay| (inlay.byte_offset, inlay.side));
        }
    }

    /// Index of the first mark whose range could intersect `[start_byte, ..)` in `O(log M)`.
    #[inline]
    pub(crate) fn first_overlapping_mark(&self, start_byte: usize) -> usize {
        self.max_mark_end.partition_point(|&end| end <= start_byte)
    }

    /// Allocation-free content digest used to suppress redundant `DirtyFlags::PAINT` invalidation.
    pub(crate) fn fingerprint(&self) -> u64 {
        let mut hash = FxHasher::default();
        self.marks.len().hash(&mut hash);
        for mark in &self.marks {
            mark.range.start.hash(&mut hash);
            mark.range.end.hash(&mut hash);
            hash_opt_color(mark.foreground, &mut hash);
            hash_opt_color(mark.background, &mut hash);
            mark.underline.hash(&mut hash);
            hash_opt_color(mark.underline_color, &mut hash);
            mark.underline_thickness.map(f32::to_bits).hash(&mut hash);
            mark.underline_wavelength.map(f32::to_bits).hash(&mut hash);
        }
        self.lines.len().hash(&mut hash);
        for line in &self.lines {
            line.byte_offset.hash(&mut hash);
            line.byte_end.hash(&mut hash);
            hash_opt_color(line.background, &mut hash);
            hash_opt_color(line.gutter_accent, &mut hash);
            line.gutter_accent_width.to_bits().hash(&mut hash);
        }
        self.inlays.len().hash(&mut hash);
        for inlay in &self.inlays {
            inlay.byte_offset.hash(&mut hash);
            inlay.label.as_ref().hash(&mut hash);
            hash_color(inlay.fill, &mut hash);
            hash_color(inlay.border, &mut hash);
            hash_color(inlay.ink, &mut hash);
            inlay.radius.to_bits().hash(&mut hash);
            inlay.side.hash(&mut hash);
        }
        hash.finish()
    }
}

fn hash_color(color: Color, hash: &mut FxHasher) {
    for ch in color.to_array() {
        ch.to_bits().hash(hash);
    }
}

fn hash_opt_color(color: Option<Color>, hash: &mut FxHasher) {
    color.is_some().hash(hash);
    if let Some(color) = color {
        hash_color(color, hash);
    }
}

impl TextDecorationOverlay {
    pub(crate) fn active_in(
        overlays: &slotmap::SparseSecondaryMap<NodeId, Self>,
        id: NodeId,
    ) -> bool {
        overlays.get(id).is_some_and(|overlay| !overlay.is_empty())
    }
}

impl UiTree {
    pub(crate) fn has_active_text_decorations(&self, id: NodeId) -> bool {
        TextDecorationOverlay::active_in(&self.text_decorations, id)
    }

    /// Borrows the paint-only text decoration overlay attached to `id`, if present.
    #[must_use]
    pub fn text_decorations(&self, id: NodeId) -> Option<&TextDecorationOverlay> {
        self.text_decorations.get(id)
    }

    /// Updates a text node's paint-only decoration overlay in place while preserving capacities.
    ///
    /// Marks only [`DirtyFlags::PAINT`] when contents change — never invalidates shaping or
    /// layout. Returns `true` if the node's decorations changed.
    pub fn update_text_decorations(
        &mut self,
        id: NodeId,
        edit: impl FnOnce(&mut TextDecorationOverlay),
    ) -> bool {
        if !self.links.contains_key(id) {
            return false;
        }
        if let Some(overlay) = self.text_decorations.get_mut(id) {
            let before = overlay.fingerprint();
            edit(overlay);
            overlay.normalize();
            let after = overlay.fingerprint();
            if before != after {
                self.mark_dirty(id, DirtyFlags::PAINT);
                return true;
            }
            return false;
        }
        let mut overlay = TextDecorationOverlay::new();
        edit(&mut overlay);
        if overlay.is_empty() {
            return false;
        }
        overlay.normalize();
        self.note(id, Caps::TEXT);
        self.text_decorations.insert(id, overlay);
        self.mark_dirty(id, DirtyFlags::PAINT);
        true
    }

    /// Removes the sparse text decoration entry from `id`, returning `0 B/node` overhead.
    ///
    /// Returns `true` if a non-empty overlay was removed.
    pub fn clear_text_decorations(&mut self, id: NodeId) -> bool {
        let Some(removed) = self.text_decorations.remove(id) else {
            return false;
        };
        if !removed.is_empty() && self.links.contains_key(id) {
            self.mark_dirty(id, DirtyFlags::PAINT);
            return true;
        }
        false
    }
}
