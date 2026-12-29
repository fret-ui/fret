//! UTF-8 rope and UTF-16 LSP coordinate conversion.
use fret_editor_core::{ChangeSet, Rope};
use ls_types::{Position, Range, TextDocumentContentChangeEvent, TextDocumentSyncKind};
use std::ops::Range as ByteRange;

fn position_from_byte(rope: &Rope, byte: usize) -> Position {
    let byte = rope.snap_boundary_floor(byte.min(rope.len_bytes()));
    let point = rope.byte_to_line_utf16_col(byte).unwrap_or_default();
    Position::new(
        point.line.try_into().unwrap_or(u32::MAX),
        point.col.try_into().unwrap_or(u32::MAX),
    )
}

/// Converts a UTF-8 byte offset to a clamped UTF-16 LSP position.
#[must_use]
pub fn byte_to_lsp_position(rope: &Rope, byte: usize) -> Position {
    position_from_byte(rope, byte)
}

/// Converts a UTF-16 LSP position to a valid UTF-8 cursor boundary.
#[must_use]
pub fn lsp_position_to_byte(rope: &Rope, pos: Position) -> usize {
    let line = pos.line as usize;
    let col = pos.character as usize;
    rope.line_utf16_col_to_byte(line, col)
        .or_else(|_| rope.line_utf16_col_to_byte(line, col.saturating_sub(1)))
        .unwrap_or(rope.len_bytes())
}

/// Converts a UTF-8 byte range to an LSP range.
#[must_use]
pub fn byte_range_to_lsp_range(rope: &Rope, range: ByteRange<usize>) -> Range {
    let start = range.start.min(rope.len_bytes());
    let end = range.end.min(rope.len_bytes()).max(start);
    Range::new(
        position_from_byte(rope, start),
        position_from_byte(rope, end),
    )
}

/// Converts an LSP range to an ordered, clamped UTF-8 byte range.
#[must_use]
pub fn lsp_range_to_byte_range(rope: &Rope, range: Range) -> ByteRange<usize> {
    let start = lsp_position_to_byte(rope, range.start);
    let end = lsp_position_to_byte(rope, range.end).max(start);
    start..end
}

pub(crate) fn full_change(rope: &Rope) -> TextDocumentContentChangeEvent {
    TextDocumentContentChangeEvent {
        range: None,
        range_length: None,
        text: rope.chunks().collect(),
    }
}

fn seam_safe(old: &Rope, new: &Rope, changes: &ChangeSet) -> bool {
    changes.desc().iter_changed_ranges().all(|range| {
        old.is_valid_cursor_boundary(range.old_from)
            && old.is_valid_cursor_boundary(range.old_to)
            && new.is_valid_cursor_boundary(range.new_from)
            && new.is_valid_cursor_boundary(range.new_to)
    })
}

/// Encodes a committed change set as sequential LSP content changes.
///
/// Ranges are emitted from the end of the old document toward the beginning. This keeps every
/// earlier UTF-16 coordinate stable while a server applies the events one by one. CRLF seams use
/// full-text synchronization because a protocol range cannot safely represent a half-pair.
#[must_use]
pub fn encode_did_change(
    old_rope: &Rope,
    new_rope: &Rope,
    changes: &ChangeSet,
    sync_kind: TextDocumentSyncKind,
) -> Vec<TextDocumentContentChangeEvent> {
    if sync_kind == TextDocumentSyncKind::NONE {
        return Vec::new();
    }
    if sync_kind != TextDocumentSyncKind::INCREMENTAL || !seam_safe(old_rope, new_rope, changes) {
        return vec![full_change(new_rope)];
    }
    let mut payload = changes.inserted_text();
    let mut events = Vec::new();
    for r in changes.desc().iter_changed_ranges() {
        let (text, rest) = payload.split_at(r.new_to - r.new_from);
        payload = rest;
        events.push(TextDocumentContentChangeEvent {
            range: Some(byte_range_to_lsp_range(old_rope, r.old_from..r.old_to)),
            range_length: None,
            text: text.to_owned(),
        });
    }
    events.reverse();
    events
}

// Display coordinates clamp. Writes and semantic streams must round-trip exactly.
pub(crate) fn strict_position(rope: &Rope, pos: Position) -> Option<usize> {
    let byte = rope
        .line_utf16_col_to_byte(pos.line as usize, pos.character as usize)
        .ok()?;
    (position_from_byte(rope, byte) == pos).then_some(byte)
}

pub(crate) fn write_range(rope: &Rope, range: Range) -> Option<ByteRange<usize>> {
    let start = strict_position(rope, range.start)?;
    let end = strict_position(rope, range.end)?;
    (start <= end
        && rope.snap_grapheme_floor(start) == start
        && rope.snap_grapheme_floor(end) == end)
        .then_some(start..end)
}

/// LSP permits ordered insertions followed by one replacement at a common start.
pub(crate) fn ordered_edits(
    rope: &Rope,
    edits: impl IntoIterator<Item = ls_types::TextEdit>,
) -> Option<Vec<(ByteRange<usize>, String)>> {
    let mut edits = edits
        .into_iter()
        .map(|e| Some((write_range(rope, e.range)?, e.new_text)))
        .collect::<Option<Vec<_>>>()?;
    edits.sort_by_key(|(r, _)| r.start);
    let mut out: Vec<(ByteRange<usize>, String)> = Vec::with_capacity(edits.len());
    for (r, text) in edits {
        if let Some((prev, insert)) = out.last_mut() {
            if prev.end > r.start {
                return None;
            }
            if prev.start == r.start {
                insert.push_str(&text);
                prev.end = r.end;
                continue;
            }
        }
        out.push((r, text));
    }
    Some(out)
}
