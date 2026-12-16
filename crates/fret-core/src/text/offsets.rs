//! Cumulative chunk ends. Small drafts need no storage. After a splice only the
//! edge chunks and inserted text are decoded. Later totals shift by a delta.
use super::{TextDocument, Utf16Range};
use std::ops::Range;
const CHUNK: usize = 512;
#[derive(Clone, Copy, Default)]
struct End {
    byte: usize,
    units: usize,
    scalars: usize,
}
impl End {
    fn advance(mut self, text: &str) -> Self {
        debug_assert!(text.len() <= CHUNK);
        self.byte += text.len();
        for ch in text.chars() {
            self.units += ch.len_utf16();
            self.scalars += 1;
        }
        self
    }
}
#[derive(Default)]
pub(super) struct Offsets(Vec<End>);
fn ends(text: &str, mut start: End, limit: usize) -> impl Iterator<Item = End> + '_ {
    std::iter::from_fn(move || {
        if start.byte == limit {
            return None;
        }
        // Balance the final pair so repeated insertions into a full block do
        // not leave one tiny chunk behind on each keystroke.
        let remaining = limit - start.byte;
        let size = if remaining <= CHUNK {
            remaining
        } else if remaining < CHUNK * 2 {
            remaining.div_ceil(2)
        } else {
            CHUNK
        };
        let next = text.floor_char_boundary(start.byte + size);
        start = start.advance(&text[start.byte..next]);
        Some(start)
    })
}
impl Offsets {
    pub(super) fn new(text: &str) -> Self {
        if text.len() <= CHUNK {
            return Self::default();
        }
        Self(ends(text, End::default(), text.len()).collect())
    }
    fn before(&self, i: usize) -> End {
        i.checked_sub(1).map_or_else(End::default, |i| self.0[i])
    }
    fn update(&mut self, text: &str, range: Range<usize>, inserted: usize) {
        if text.len() <= CHUNK {
            self.0.clear();
            return;
        }
        if self.0.is_empty() {
            self.0.extend(ends(text, End::default(), text.len()));
            return;
        }
        let first = self.0.partition_point(|e| e.byte < range.start);
        let mut last = (self.0.partition_point(|e| e.byte <= range.end) + 1).min(self.0.len());
        // Merge an underfilled deletion edge with its right neighbor.
        if last < self.0.len()
            && self.before(last).byte - self.before(first).byte - range.len() + inserted < CHUNK / 2
        {
            last += 1;
        }
        let old = self.before(last);
        let start = self.before(first);
        let limit = old.byte - range.len() + inserted;
        let mut new = start;
        let tail = self.0.len() - last;
        drop(
            self.0
                .splice(first..last, ends(text, start, limit).inspect(|e| new = *e)),
        );
        for e in self.0.iter_mut().rev().take(tail) {
            e.byte = e.byte - old.byte + new.byte;
            e.units = e.units - old.units + new.units;
            e.scalars = e.scalars - old.scalars + new.scalars;
        }
    }
    fn at(&self, text: &str, byte: usize) -> End {
        let start = self.before(self.0.partition_point(|e| e.byte <= byte));
        start.advance(&text[start.byte..byte])
    }
    pub(super) fn units(&self, text: &str, byte: usize) -> usize {
        self.at(text, byte).units
    }
    pub(super) fn scalars(&self, text: &str, byte: usize) -> usize {
        self.at(text, byte).scalars
    }
    fn byte(&self, text: &str, units: usize) -> Option<usize> {
        let i = self.0.partition_point(|e| e.units <= units);
        let start = self.before(i);
        let end = self.0.get(i).map_or(text.len(), |e| e.byte);
        debug_assert!(end - start.byte <= CHUNK);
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
                assert!(index.0.len() <= text.len().div_ceil(CHUNK / 2 - 3) + 1);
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
