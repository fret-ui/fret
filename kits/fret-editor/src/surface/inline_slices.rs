//! Bounded, measured prefix checkpoints for unwrapped source and composition lines.
use super::*;

const STRIDE: usize = 128;
const MAX_PREFIXES: usize = 512;

#[derive(Clone, Copy, Debug)]
pub(super) struct MeasuredPrefix {
    start: usize,
    key: DisplayKey,
    pub byte: usize,
    pub x: f32,
    pub max_width: f32,
    pub column: usize,
    pub rows: usize,
    // Horizontal interval covered by the following chunk, including leading pills.
    through: f32,
}
impl MeasuredPrefix {
    pub(super) fn has_ghost(&self) -> bool {
        matches!(self.key, DisplayKey::Ghost(_))
    }
}

impl EditorViewportSurface {
    /// All three targeting modes choose from the same grapheme-aligned checkpoints.
    /// Only measure missing chunks. The cache never retains their source or glyphs.
    pub(super) fn measured_prefix(
        &mut self,
        source: &LineSource,
        target: SliceTarget,
        key: DisplayKey,
        width: f32,
        cache: &mut TextLayoutCache,
    ) -> MeasuredPrefix {
        let range = &source.content;
        let margin = self.config.horizontal_slice_margin_px.max(width * 0.5);
        let (goal_byte, goal_x) = match target {
            SliceTarget::TargetByte(b) => (
                range.start + b.min(range.len()).saturating_sub(STRIDE),
                f32::INFINITY,
            ),
            SliceTarget::FocusX(x) => (range.end, (x - width * 0.5 - margin).max(0.)),
            SliceTarget::ViewportScroll => (range.end, (self.scroll_x as f32 - margin).max(0.)),
        };
        let mut prefix = MeasuredPrefix {
            start: range.start,
            key,
            byte: range.start,
            x: 0.,
            column: 0,
            rows: 0,
            max_width: 0.,
            through: 0.,
        };
        for entry in self.inline_prefixes.iter().rev() {
            if entry.start == range.start
                && entry.key == key
                && entry.byte <= goal_byte
                && entry.max_width <= goal_x
                && (entry.byte > prefix.byte
                    || (entry.byte == prefix.byte && entry.through > prefix.through))
            {
                prefix = *entry;
            }
        }
        if prefix.through > goal_x || goal_x == 0. {
            return prefix;
        }
        let mut piece = CachedGlyphPiece::default();
        let tab = self.config.effective_tab_width();
        let mut buf = std::mem::take(&mut self.scratch_display_buf);
        while prefix.byte + STRIDE <= goal_byte {
            let end = snap_grapheme_ceil_rope(&source.rope, prefix.byte + STRIDE);
            if end > goal_byte || end >= range.end {
                break;
            }
            let mut next = prefix;
            next.byte = end;
            next.through = 0.;
            let mut hint = self
                .hints
                .partition_point(|h| h.anchor < source.document_byte(prefix.byte, true));
            let mut at = prefix.byte;
            buf.clear();
            if let Ok(chunks) = source.rope.chunks_in(at..end) {
                for ch in chunks.flat_map(str::chars) {
                    let raw = source.document_byte(at, true);
                    while self.hints.get(hint).is_some_and(|h| h.anchor < raw) {
                        hint += 1;
                    }
                    let mut append_hints = |buf: &mut String| {
                        while let Some(h) = self.hints.get(hint)
                            && h.anchor == raw
                        {
                            append_pill(buf, h);
                            hint += 1;
                        }
                    };
                    if source.cut.is_empty() {
                        append_hints(&mut buf);
                    }
                    if matches!(key, DisplayKey::Preedit(_))
                        && let Some(pre) = &self.ime_preedit
                        && pre.anchor_byte == source.document_byte(at, false)
                    {
                        for c in pre.text[pre.display_range(self.rope())].chars() {
                            append_display(&mut buf, c, &mut next.column, tab);
                        }
                    }
                    if !source.cut.is_empty() {
                        append_hints(&mut buf);
                    }
                    if matches!(key, DisplayKey::Ghost(anchor) if anchor == at) {
                        for c in self.ghost.chars() {
                            append_display(&mut buf, c, &mut next.column, tab);
                        }
                    }
                    append_display(&mut buf, ch, &mut next.column, tab);
                    at += ch.len_utf8();
                }
            }
            self.shape_single_piece(&buf, false, cache, &mut piece, None);
            next.x = if piece.breaks > 0 {
                piece.last_advance
            } else {
                prefix.x + piece.advance
            };
            next.rows += piece.breaks;
            next.max_width = prefix
                .max_width
                .max(prefix.x + piece.first_advance)
                .max(piece.advance);
            prefix.through = next.max_width;
            if self.inline_prefixes.len() == MAX_PREFIXES {
                self.inline_prefixes.remove(0);
            }
            self.inline_prefixes.push(prefix);
            if prefix.through > goal_x {
                break;
            }
            prefix = next;
        }
        // Cache the terminal prefix too. An explicit TargetByte lookup can stop exactly
        // on a checkpoint without ever measuring the next chunk.
        if prefix.through == 0.
            && prefix.byte != range.start
            && !self
                .inline_prefixes
                .iter()
                .any(|p| p.start == range.start && p.key == key && p.byte == prefix.byte)
        {
            if self.inline_prefixes.len() == MAX_PREFIXES {
                self.inline_prefixes.remove(0);
            }
            self.inline_prefixes.push(prefix);
        }
        self.scratch_display_buf = buf;
        prefix
    }
}
