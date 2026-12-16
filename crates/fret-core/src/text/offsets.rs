//! Implicit AVL sequence. Each block owns local counts, never absolute offsets.
//! An edit remeasures its edge blocks and repairs only their ancestor paths.
use super::{TextDocument, Utf16Range};
use std::ops::Range;
const CHUNK: usize = 512;

#[cfg(test)]
thread_local! {static WORK: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };}
#[inline]
pub(super) fn visit(bytes: usize) {
    #[cfg(test)]
    {
        let (nodes, scanned) = WORK.get();
        WORK.set((nodes + 1, scanned + bytes));
    }
    #[cfg(not(test))]
    let _ = bytes;
}

#[derive(Clone, Copy, Default)]
struct Counts {
    byte: usize,
    units: usize,
    scalars: usize,
    trailing_ri: usize,
}
impl Counts {
    fn measure(text: &str) -> Self {
        debug_assert!(text.len() <= CHUNK);
        visit(text.len());
        let mut result = Self {
            byte: text.len(),
            ..Self::default()
        };
        for c in text.chars() {
            result.units += c.len_utf16();
            result.scalars += 1;
            result.trailing_ri = if matches!(c, '🇦'..='🇿') {
                result.trailing_ri + 1
            } else {
                0
            };
        }
        result
    }
    fn then(self, right: Self) -> Self {
        Self {
            byte: self.byte + right.byte,
            units: self.units + right.units,
            scalars: self.scalars + right.scalars,
            trailing_ri: if right.trailing_ri == right.scalars {
                self.trailing_ri + right.trailing_ri
            } else {
                right.trailing_ri
            },
        }
    }
}

#[derive(Default)]
pub(super) struct Offsets(Option<Box<Block>>);
struct Block {
    left: Offsets,
    right: Offsets,
    own: Counts,
    total: Counts,
    height: u16,
}
impl Block {
    fn refresh(&mut self) {
        visit(0);
        self.total = self.left.total().then(self.own).then(self.right.total());
        self.height = 1 + self.left.height().max(self.right.height());
    }
    fn children(&mut self, right: bool) -> &mut Offsets {
        if right {
            &mut self.right
        } else {
            &mut self.left
        }
    }
}
impl Offsets {
    fn total(&self) -> Counts {
        self.0.as_ref().map_or_else(Counts::default, |b| b.total)
    }
    fn height(&self) -> u16 {
        self.0.as_ref().map_or(0, |b| b.height)
    }
    fn rotate(&mut self, right: bool) {
        let Some(mut old) = self.0.take() else { return };
        let Some(mut root) = old.children(!right).0.take() else {
            self.0 = Some(old);
            return;
        };
        old.children(!right).0 = root.children(right).0.take();
        old.refresh();
        root.children(right).0 = Some(old);
        root.refresh();
        self.0 = Some(root);
    }
    fn balance(&mut self) {
        let Some(b) = self.0.as_mut() else { return };
        b.refresh();
        if b.left.height().abs_diff(b.right.height()) <= 1 {
            return;
        }
        let right = b.left.height() > b.right.height();
        let heavy = b.children(!right);
        let Some(child) = heavy.0.as_ref() else {
            return;
        };
        let double_rotation = if right {
            child.right.height() > child.left.height()
        } else {
            child.left.height() > child.right.height()
        };
        if double_rotation {
            heavy.rotate(!right);
        }
        self.rotate(right);
    }
    // Insert before, overwrite or remove the block at an exact byte boundary.
    fn change(&mut self, byte: usize, replacement: Option<Counts>, insert: bool) {
        let Some(b) = self.0.as_mut() else {
            let Some(own) = replacement else { return };
            self.0 = Some(Box::new(Block {
                own,
                total: own,
                height: 1,
                left: Self::default(),
                right: Self::default(),
            }));
            return;
        };
        let left = b.left.total().byte;
        if byte < left || byte == left && insert {
            b.left.change(byte, replacement, insert);
        } else if byte > left {
            b.right
                .change(byte - left - b.own.byte, replacement, insert);
        } else if let Some(own) = replacement {
            b.own = own;
        } else if b.right.0.is_none() {
            self.0 = b.left.0.take();
            return;
        } else {
            b.own = b.right.locate(0, false).1;
            b.right.change(0, None, false);
        }
        self.balance();
    }
    fn locate(&self, offset: usize, utf16: bool) -> (Counts, Counts) {
        let mut current = self;
        let mut prefix = Counts::default();
        let key = |c: Counts| if utf16 { c.units } else { c.byte };
        while let Some(b) = &current.0 {
            visit(0);
            let before = prefix.then(b.left.total());
            let end = before.then(b.own);
            if offset < key(before) {
                current = &b.left;
            } else if offset < key(end) {
                return (before, b.own);
            } else {
                prefix = end;
                current = &b.right;
            }
        }
        (prefix, Counts::default())
    }
    pub(super) fn new(text: &str) -> Self {
        let mut index = Self::default();
        if text.len() > CHUNK {
            index.update(text, 0..0, text.len());
        }
        index
    }
    fn update(&mut self, text: &str, range: Range<usize>, inserted: usize) {
        if text.len() <= CHUNK {
            self.0 = None;
            return;
        }
        let old_len = self.total().byte;
        let (start, first) = self.locate(range.start.min(old_len.saturating_sub(1)), false);
        let mut end = start.byte + first.byte;
        let mut limit = if old_len == 0 {
            text.len()
        } else {
            let tail = end;
            while end < range.end {
                let block = self.locate(tail, false).1;
                self.change(tail, None, false);
                end += block.byte;
            }
            end - range.len() + inserted
        };
        if limit - start.byte < CHUNK / 2 && end < old_len {
            let block = self.locate(start.byte + first.byte, false).1;
            self.change(start.byte + first.byte, None, false);
            limit += block.byte;
        }
        let mut at = start.byte;
        if at == limit {
            self.change(at, None, false);
        }
        while at < limit {
            let remaining = limit - at;
            let size = if remaining <= CHUNK {
                remaining
            } else {
                remaining.div_ceil(2).min(CHUNK)
            };
            let next = text.floor_char_boundary(at + size);
            self.change(
                at,
                Some(Counts::measure(&text[at..next])),
                at != start.byte || old_len == 0,
            );
            at = next;
        }
    }
    fn at(&self, text: &str, byte: usize) -> Counts {
        let (prefix, _) = self.locate(byte, false);
        prefix.then(Counts::measure(&text[prefix.byte..byte]))
    }
    // Cut only at a known pair boundary within an RI run, leaving enough
    // preceding indicators for a backward step, even at an odd final flag.
    pub(super) fn context(&self, text: &str, byte: usize) -> usize {
        if byte < 16 || !matches!(text[..byte].chars().next_back(), Some('🇦'..='🇿')) {
            return 0;
        }
        let n = self.at(text, byte).trailing_ri;
        if n >= 4 { byte - 4 * (2 + n % 2) } else { 0 }
    }
    pub(super) fn units(&self, text: &str, byte: usize) -> usize {
        self.at(text, byte).units
    }
    pub(super) fn scalars(&self, text: &str, byte: usize) -> usize {
        self.at(text, byte).scalars
    }
    fn byte(&self, text: &str, units: usize) -> Option<usize> {
        let (start, block) = self.locate(units, true);
        let end = if self.0.is_some() {
            start.byte + block.byte
        } else {
            text.len()
        };
        visit(end - start.byte);
        let mut remaining = units - start.units;
        let mut byte = start.byte;
        for ch in text[byte..end].chars() {
            if remaining == 0 {
                break;
            }
            remaining = remaining.checked_sub(ch.len_utf16())?;
            byte += ch.len_utf8();
        }
        (remaining == 0).then_some(byte)
    }
    #[cfg(test)]
    fn len(&self) -> usize {
        self.0
            .as_ref()
            .map_or(0, |b| 1 + b.left.len() + b.right.len())
    }
    pub(super) fn range(&self, text: &str, range: Utf16Range) -> Option<Range<usize>> {
        if range.start > range.end {
            return None;
        }
        Some(self.byte(text, range.start)?..self.byte(text, range.end)?)
    }
}
impl TextDocument {
    pub(super) fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        if !self.draft.replace(range.clone(), text) {
            return false;
        }
        self.offsets.update(&self.draft, range, text.len());
        true
    }
}

impl std::fmt::Debug for Offsets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<editor offsets>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_edits_at_one_position_keep_the_index_compact() {
        let mut text = "a".repeat(4096);
        let mut index = Offsets::new(&text);
        for insert in [true, false] {
            for _ in 0..1024 {
                let (range, value) = if insert {
                    (11..11, "🦀")
                } else {
                    (11..15, "")
                };
                text.replace_range(range.clone(), value);
                index.update(&text, range, value.len());
                assert!(index.len() <= text.len().div_ceil(CHUNK / 2 - 3) + 1);
                let units = 4096 + (text.len() - 4096) / 2;
                assert_eq!(index.units(&text, text.len()), units);
                assert_eq!(index.byte(&text, units - 1), Some(text.len() - 1));
            }
        }
    }
    #[test]
    fn local_steps_and_indexed_queries_stay_within_a_chunk_after_edits() {
        for size in [10 * 1024, 100 * 1024, 1024 * 1024] {
            let mut text = "😀".repeat(size / 4);
            let mut index = Offsets::new(&text);
            for tenth in [1, 5, 9] {
                let byte = size / 40 * tenth * 4;
                let units = byte / 2;
                for g in ["🇨🇳", "👨‍👩‍👧‍👦", "é", "한", "\r\n", "شَ"]
                {
                    text.insert_str(byte, g);
                    index.update(&text, byte..byte, g.len());
                    let end = byte + g.len();
                    for backwards in [true, false] {
                        let (at, expected) = if backwards { (end, byte) } else { (byte, end) };
                        let mut visited = 0;
                        assert_eq!(
                            super::super::edit::adjacent_boundary(&text, at, backwards, |n| {
                                visited += n
                            }),
                            Some(expected)
                        );
                        assert!(visited <= 136);
                    }
                    let last = units + g.encode_utf16().count();
                    assert_eq!(index.units(&text, end), last);
                    assert_eq!(
                        index.range(&text, Utf16Range::new(units, last)),
                        Some(byte..end)
                    );
                    assert_eq!(index.byte(&text, last + 1), None);
                    assert_eq!(index.units(&text, text.len()), size / 2 + last - units);
                    text.replace_range(byte..end, "");
                    index.update(&text, byte..end, 0);
                    assert_eq!(index.units(&text, text.len()), size / 2);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn editor_delete_work_is_bounded_at_document_edges_and_middle() {
    use crate::{KeyCode, KeyStroke};
    for size in [10 * 1024, 100 * 1024, 1024 * 1024] {
        for token in ["a", "🇨"] {
            let text = token.repeat(size / token.len());
            for byte in [0, size / 2, size] {
                for back in [false, true] {
                    let (mut tree, id) = super::edit::tests::editor(&text);
                    let units = text[..byte].encode_utf16().count();
                    assert!(tree.set_text_selection_utf16(id, [units; 2]));
                    let stroke = KeyStroke::logical(
                        if back {
                            KeyCode::Backspace
                        } else {
                            KeyCode::Delete
                        },
                        Default::default(),
                    );
                    WORK.set((0, 0));
                    let stats = allocation_counter::measure(|| {
                        assert!(tree.edit_text_key(id, id, &stroke));
                    });
                    let (nodes, scanned) = WORK.get();
                    let removed = if back && byte == 0 || !back && byte == size {
                        0
                    } else if token == "a" {
                        1
                    } else {
                        8
                    };
                    let edit = tree.text_edit(id).unwrap();
                    assert_eq!(edit.draft().len(), size - removed);
                    assert_eq!(
                        edit.utf16_offset(size - removed),
                        edit.draft().encode_utf16().count()
                    );
                    assert!(
                        nodes <= 100 && scanned <= 4 * CHUNK && stats.count_total <= 10,
                        "{size}/{byte}/{back}/{token}: {nodes}, {scanned}, {stats:?}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn front_splices_update_only_an_avl_path_and_edge_blocks() {
    let mut text = "🇦".repeat(1024 * 1024 / 4);
    let mut index = Offsets::new(&text);
    for (range, insert) in [(0..0, "🇧"), (0..4, ""), (509 * 4..1031 * 4, "漢字")] {
        text.replace_range(range.clone(), insert);
        WORK.set((0, 0));
        index.update(&text, range, insert.len());
        let (nodes, scanned) = WORK.get();
        assert!(
            nodes < 256 && scanned <= 2 * CHUNK,
            "{nodes} nodes, {scanned} bytes"
        );
        let counts = index.at(&text, text.len());
        assert_eq!(counts.scalars, text.chars().count());
        assert_eq!(counts.units, text.encode_utf16().count());
        assert_eq!(
            counts.trailing_ri,
            text.chars()
                .rev()
                .take_while(|&c| matches!(c, '🇦'..='🇿'))
                .count()
        );
    }
}
