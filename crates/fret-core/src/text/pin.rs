//! PIN normalization shared by typed, clipboard and semantic edits.
use super::TextEditState;
use std::{borrow::Cow, ops::Range};
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete, UnicodeSegmentation};

#[derive(Debug, Default, Clone, Copy)]
/// Accepted character set of a segmented PIN editor.
pub enum PinPattern {
    /// ASCII digits after width normalization.
    Numeric,
    /// ASCII letters and digits after width normalization.
    Alphanumeric,
    #[default]
    /// Single-line text.
    Any,
}

impl PinPattern {
    /// Returns the canonical name used by the semantic editor.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Numeric => "numeric",
            Self::Alphanumeric => "alphanumeric",
            Self::Any => "any",
        }
    }

    /// Checks one normalized character.
    pub fn accepts(self, ch: char) -> bool {
        match self {
            Self::Numeric => ch.is_ascii_digit(),
            Self::Alphanumeric => ch.is_ascii_alphanumeric(),
            Self::Any => !matches!(
                ch,
                '\n' | '\r' | '\u{2028}' | '\u{2029}' | '\u{85}' | '\u{b}' | '\u{c}'
            ),
        }
    }

    /// Converts full-width Latin letters and digits to ASCII.
    pub fn normalize(ch: char) -> char {
        match ch {
            '０'..='９' | 'Ａ'..='Ｚ' | 'ａ'..='ｚ' => ((ch as u32 - 0xfee0) as u8) as char,
            _ => ch,
        }
    }

    /// Normalizes and filters text before applying the length constraint.
    pub fn filter(self, text: &str) -> Cow<'_, str> {
        if text
            .chars()
            .all(|ch| Self::normalize(ch) == ch && self.accepts(ch))
        {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(
                text.chars()
                    .map(Self::normalize)
                    .filter(|&ch| self.accepts(ch))
                    .collect(),
            )
        }
    }
    /// Counts visible slots in a normalized PIN.
    pub fn slots(self, text: &str) -> usize {
        if matches!(self, Self::Any) || !text.is_ascii() {
            text.graphemes(true).count()
        } else {
            text.len()
        }
    }
    /// Returns the filtered insertion and an optional UTF-16 override of the selection.
    /// Composition owns its original range until the stamped commit is consumed.
    pub fn replacement<'a>(
        self,
        length: usize,
        edit: &TextEditState,
        text: &'a str,
        typing: bool,
    ) -> (Cow<'a, str>, Option<[usize; 2]>) {
        let draft = edit.draft();
        let ime = edit.marked_range().or_else(|| edit.pending_ime_range());
        let range = ime.clone().unwrap_or_else(|| edit.selection());
        let filtered = self.filter(text);
        let max = length;
        let fit = |text: Cow<'a, str>, slots, bytes: Range<usize>, selection| {
            let mut text = limit_pin_replacement(text, slots);
            let end = edit.limit_replacement(&bytes, &text).len();
            if end == 0 {
                return (Cow::Borrowed(""), None);
            }
            truncate(&mut text, end);
            (text, selection)
        };
        if ime.is_none() && !filtered.is_empty() {
            let count = self.slots(&filtered);
            // A keyboard can deliver one cluster in several commits. Extending
            // the previous slot must not overwrite its neighbor.
            if matches!(self, Self::Any)
                && typing
                && count == 1
                && range.is_empty()
                && length > 0
                && joins_previous(&draft[..range.start], &filtered)
            {
                return fit(filtered, 1, range, None);
            }
            if count >= length {
                return fit(
                    filtered,
                    max,
                    0..draft.len(),
                    Some([0, edit.utf16_offset(draft.len())]),
                );
            }
            if typing && range.is_empty() && count == 1 && max > 0 {
                let caret = edit.caret_utf16();
                if let Some(ch) = draft[edit.caret()..].graphemes(true).next() {
                    return fit(
                        filtered,
                        1,
                        edit.caret()..edit.caret() + ch.len(),
                        Some([caret, caret + ch.encode_utf16().count()]),
                    );
                }
                if self.slots(draft) == max
                    && let Some(ch) = draft.graphemes(true).next_back()
                {
                    return fit(
                        filtered,
                        1,
                        edit.caret() - ch.len()..edit.caret(),
                        Some([caret - ch.encode_utf16().count(), caret]),
                    );
                }
            }
        }
        let retained = retained_pin_characters(draft, range.clone());
        fit(filtered, max.saturating_sub(retained), range, None)
    }

    /// Normalizes an authoritative PIN subject to independent slot and scalar limits.
    pub fn normalized_with_budget(
        self,
        text: &str,
        slots: usize,
        scalars: Option<usize>,
    ) -> Cow<'_, str> {
        let mut value = self.normalized(text, slots);
        if let Some(end) = scalars.and_then(|n| value.char_indices().nth(n).map(|(i, _)| i)) {
            let boundary = super::edit::grapheme_floor(&value, end);
            truncate(&mut value, boundary);
        }
        value
    }

    /// Normalizes a complete value and enforces the slot limit.
    pub fn normalized(self, text: &str, maximum: usize) -> Cow<'_, str> {
        limit_pin_replacement(self.filter(text), maximum)
    }
}

fn joins_previous(prefix: &str, inserted: &str) -> bool {
    let mut cursor = GraphemeCursor::new(prefix.len(), prefix.len() + inserted.len(), true);
    loop {
        match cursor.is_boundary(inserted, prefix.len()) {
            Err(GraphemeIncomplete::PreContext(end)) => cursor.provide_context(&prefix[..end], 0),
            result => return result == Ok(false),
        }
    }
}

fn limit_pin_replacement(mut text: Cow<'_, str>, maximum: usize) -> Cow<'_, str> {
    let end = if text.is_ascii() {
        (text.len() > maximum).then_some(maximum)
    } else {
        text.grapheme_indices(true).nth(maximum).map(|(i, _)| i)
    };
    if let Some(end) = end {
        truncate(&mut text, end);
    }
    text
}

fn truncate(text: &mut Cow<'_, str>, end: usize) {
    match text {
        Cow::Borrowed(text) => *text = &text[..end],
        Cow::Owned(text) => text.truncate(end),
    }
}

fn retained_pin_characters(draft: &str, selection: Range<usize>) -> usize {
    if draft.is_ascii() {
        draft.len() - selection.len()
    } else {
        draft[..selection.start].graphemes(true).count()
            + draft[selection.end..].graphemes(true).count()
    }
}

#[cfg(test)]
fn pin_byte_at_utf16(text: &str, index: usize) -> usize {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if units >= index {
            return byte;
        }
        units += ch.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod pin_utf16_tests {
    use super::{pin_byte_at_utf16, retained_pin_characters};

    #[test]
    fn full_width_pin_characters_normalize_before_filtering() {
        assert_eq!(super::PinPattern::Numeric.filter("Ａ０９ｚ"), "09");
        assert_eq!(
            super::PinPattern::Alphanumeric.filter("ＡＺ-ａｚ１９"),
            "AZaz19"
        );
        assert_eq!(super::PinPattern::Any.filter("字Ａ７"), "字A7");
    }

    #[test]
    fn pin_byte_at_utf16_snaps_mid_surrogate_monotonically() {
        let text = "😀a🦀";
        let utf16_len = text.encode_utf16().count();
        assert_eq!(utf16_len, 5);
        assert_eq!(pin_byte_at_utf16(text, 0), 0);
        // Mid-surrogate offset inside '😀' (UTF-16 units 0..2, bytes 0..4) snaps forward to 'a' (byte 4),
        // never falling through to text.len() and inverting a range.
        assert_eq!(pin_byte_at_utf16(text, 1), 4);
        assert_eq!(pin_byte_at_utf16(text, 2), 4);
        assert_eq!(pin_byte_at_utf16(text, 3), 5);
        assert_eq!(pin_byte_at_utf16(text, 4), text.len());
        assert_eq!(pin_byte_at_utf16(text, 5), text.len());
        assert_eq!(pin_byte_at_utf16(text, 99), text.len());

        for start_u16 in 0..=utf16_len + 1 {
            for end_u16 in start_u16..=utf16_len + 1 {
                let start = pin_byte_at_utf16(text, start_u16);
                let end = pin_byte_at_utf16(text, end_u16);
                assert!(start <= end && end <= text.len());
                assert!(text.is_char_boundary(start) && text.is_char_boundary(end));
                assert!(retained_pin_characters(text, start..end) <= text.chars().count());
            }
        }
    }
}
