use unicode_segmentation::UnicodeSegmentation;

use super::TextStyle;
use crate::{NodeId, TreeError, UiTree, UiValue};

/// One exclusive limit on the visible prefix. The shaping mode stays unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum RevealLimit {
    /// Show the complete text.
    #[default]
    All,
    /// Show at most this many extended grapheme clusters.
    Chars(u32),
    /// Show this fraction of grapheme clusters, rounded to the nearest cluster.
    /// Values outside `0..=1` and non-finite values are ignored.
    Ratio(f32),
}

impl TextStyle {
    /// Replaces the reveal limit. Invalid ratios leave the style unchanged.
    pub fn set_reveal_limit(&mut self, limit: RevealLimit) -> bool {
        if matches!(limit, RevealLimit::Ratio(r) if !(0.0..=1.0).contains(&r)) {
            return false;
        }
        super::update(&mut self.reveal, limit)
    }

    pub(super) fn update_reveal(&mut self, name: &str, value: &UiValue) -> Option<bool> {
        use RevealLimit::*;
        let limit = match (name, value) {
            ("visible-chars", UiValue::Null) if matches!(self.reveal, Chars(_)) => All,
            ("visible-ratio", UiValue::Null) if matches!(self.reveal, Ratio(_)) => All,
            (_, UiValue::Null) => return Some(false),
            ("visible-chars", _) => Chars(visible_chars(value)?),
            ("visible-ratio", UiValue::F64(r)) if (0.0..=1.0).contains(r) => Ratio(*r as f32),
            ("visible-ratio", UiValue::I64(0) | UiValue::U64(0)) => Ratio(0.0),
            ("visible-ratio", UiValue::I64(1) | UiValue::U64(1)) => Ratio(1.0),
            _ => return None,
        };
        Some(self.set_reveal_limit(limit))
    }
}

impl UiTree {
    /// Takes exclusive control of a live node's reveal limit. Returns whether it changed.
    ///
    /// # Errors
    /// Returns [`TreeError::MissingNode`] for a stale node ID.
    pub fn set_reveal_limit(&mut self, id: NodeId, limit: RevealLimit) -> Result<bool, TreeError> {
        Ok(self.node_mut(id)?.set_reveal_limit(limit))
    }
}

/// Determines whether a reveal changes the input to shaping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VisibleCharsMode {
    /// Keep the full shaping, wrapping, alignment and measurement.
    #[default]
    AfterShaping,
    /// Shape and measure only the visible source prefix.
    BeforeShaping,
}

fn visible_chars(value: &UiValue) -> Option<u32> {
    Some(match value {
        UiValue::I64(value) => u32::try_from(*value).ok()?,
        UiValue::U64(value) => u32::try_from(*value).ok()?,
        UiValue::F64(value)
            if (0.0..=f64::from(u32::MAX)).contains(value) && value.fract() == 0.0 =>
        {
            *value as u32
        }
        _ => return None,
    })
}

/// Word joiners have grapheme breaks on both sides. Consume both joiners and
/// the object together only when the complete reserved sequence is present.
pub(super) fn reveal_grapheme_indices(text: &str) -> impl Iterator<Item = (usize, &str)> {
    use super::RichToken;
    let mut units = text.grapheme_indices(true);
    std::iter::from_fn(move || {
        let (byte, unit) = units.next()?;
        if text[byte..].starts_with(RichToken::JOINED_SLOT) {
            let end = byte + RichToken::JOINED_SLOT.len();
            while text.len() - units.as_str().len() < end {
                units.next()?;
            }
            Some((byte, &text[byte..end]))
        } else {
            Some((byte, unit))
        }
    })
}

/// Counts extended Unicode grapheme clusters using the same boundary rule as `visible-chars`.
pub fn reveal_grapheme_count(text: &str) -> usize {
    reveal_grapheme_indices(text).count()
}

/// Returns the first extended Unicode grapheme cluster of `text`, if any.
pub fn next_reveal_grapheme(text: &str) -> Option<&str> {
    reveal_grapheme_at(text, 0)
}

/// Returns the `index`-th extended Unicode grapheme cluster of `text`, if any.
pub fn reveal_grapheme_at(text: &str, index: usize) -> Option<&str> {
    reveal_grapheme_indices(text)
        .nth(index)
        .map(|(_, unit)| unit)
}

pub(super) fn byte_limit(text: &str, reveal: RevealLimit) -> Option<usize> {
    let count = match reveal {
        RevealLimit::Chars(n) => n as usize,
        RevealLimit::Ratio(r) if (0.0..1.0).contains(&r) => {
            (reveal_grapheme_count(text) as f32 * r).round() as usize
        }
        RevealLimit::All | RevealLimit::Ratio(_) => return None,
    };
    reveal_grapheme_indices(text)
        .nth(count)
        .map(|(byte, _)| byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_slots_share_one_boundary_across_count_index_step_and_ratio() {
        let slot = crate::text::RichToken::JOINED_SLOT;
        assert_eq!(slot, "\u{2060}\u{fffc}\u{2060}");
        for units in [
            &[slot][..],
            &[slot, "中"],
            &["e\u{301}", slot, "界"],
            &["前", slot, slot],
            &[slot, slot, "👩‍🚀", slot],
        ] {
            let text = units.concat();
            assert_eq!(reveal_grapheme_count(&text), units.len());
            let mut byte = 0;
            for (index, &unit) in units.iter().enumerate() {
                assert_eq!(next_reveal_grapheme(&text[byte..]), Some(unit));
                assert_eq!(reveal_grapheme_at(&text, index), Some(unit));
                assert_eq!(
                    byte_limit(&text, RevealLimit::Chars(index as u32)),
                    Some(byte)
                );
                assert_eq!(
                    byte_limit(&text, RevealLimit::Ratio(index as f32 / units.len() as f32)),
                    Some(byte)
                );
                byte += unit.len();
            }
            assert_eq!(byte, text.len());
            assert_eq!(reveal_grapheme_at(&text, units.len()), None);
            for limit in [
                RevealLimit::All,
                RevealLimit::Ratio(1.),
                RevealLimit::Chars(units.len() as u32),
            ] {
                assert_eq!(byte_limit(&text, limit), None);
            }
        }
    }
}
