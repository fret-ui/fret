//! PIN normalization shared by typed, clipboard and semantic edits.
use super::TextEditState;
use std::{borrow::Cow, ops::Range};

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
        let max = edit
            .config()
            .and_then(|config| config.max_length)
            .map_or(length, |max| max.min(length));
        if ime.is_none() && !filtered.is_empty() {
            let count = filtered.chars().count();
            if count >= length {
                return (
                    limit_pin_replacement(filtered, max),
                    Some([0, draft.encode_utf16().count()]),
                );
            }
            if typing && range.is_empty() && count == 1 && max > 0 {
                let caret = edit.caret_utf16();
                if let Some(ch) = draft[pin_byte_at_utf16(draft, caret)..].chars().next() {
                    return (filtered, Some([caret, caret + ch.len_utf16()]));
                }
                if draft.chars().count() == max
                    && let Some(ch) = draft.chars().next_back()
                {
                    return (filtered, Some([caret - ch.len_utf16(), caret]));
                }
            }
        }
        let retained = retained_pin_characters(draft, range);
        (
            limit_pin_replacement(filtered, max.saturating_sub(retained)),
            None,
        )
    }

    /// Normalizes a complete value and enforces the character limit.
    pub fn normalized(self, text: &str, maximum: usize) -> Cow<'_, str> {
        limit_pin_replacement(self.filter(text), maximum)
    }
}

fn limit_pin_replacement(mut text: Cow<'_, str>, maximum: usize) -> Cow<'_, str> {
    if let Some((end, _)) = text.char_indices().nth(maximum) {
        match &mut text {
            Cow::Borrowed(text) => *text = &text[..end],
            Cow::Owned(text) => text.truncate(end),
        }
    }
    text
}

fn retained_pin_characters(draft: &str, selection: Range<usize>) -> usize {
    draft[..selection.start].chars().count() + draft[selection.end..].chars().count()
}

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
