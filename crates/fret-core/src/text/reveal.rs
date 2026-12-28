use unicode_segmentation::UnicodeSegmentation;

use super::TextStyle;
use crate::{NodeId, NodeMut, TreeError, UiTree, UiValue};

/// One exclusive limit on the visible prefix. The shaping mode stays unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum RevealLimit {
    /// Clear both limits and show the complete text.
    #[default]
    All,
    /// Show at most this many extended grapheme clusters.
    Chars(u32),
    /// Show this fraction of grapheme clusters, rounded to the nearest cluster.
    /// Values outside `0..=1` and non-finite values are ignored.
    Ratio(f32),
}

impl RevealLimit {
    fn limits(self) -> Option<(Option<u32>, Option<f32>)> {
        match self {
            Self::All => Some((None, None)),
            Self::Chars(count) => Some((Some(count), None)),
            Self::Ratio(ratio) if (0.0..=1.0).contains(&ratio) => Some((None, Some(ratio))),
            Self::Ratio(_) => None,
        }
    }
}

impl TextStyle {
    /// Replaces both reveal properties. Returns whether the style changed.
    pub fn set_reveal_limit(&mut self, limit: RevealLimit) -> bool {
        let Some(limits) = limit.limits() else {
            return false;
        };
        let changed = (self.visible_chars, self.visible_ratio) != limits;
        (self.visible_chars, self.visible_ratio) = limits;
        changed
    }
}

impl NodeMut<'_> {
    /// Replaces both reveal properties with the normal shaping and paint invalidation.
    pub fn set_reveal_limit(&mut self, limit: RevealLimit) -> bool {
        let Some((chars, ratio)) = limit.limits() else {
            return false;
        };
        let count = chars.map_or(UiValue::Null, |n| UiValue::U64(n.into()));
        let fraction = ratio.map_or(UiValue::Null, |r| UiValue::F64(r.into()));
        let changed = self.apply_property("visible-chars", &count);
        self.apply_property("visible-ratio", &fraction) || changed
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

pub(super) fn visible_chars(value: &UiValue) -> Option<Option<u32>> {
    Some(Some(match value {
        UiValue::I64(value) => u32::try_from(*value).ok()?,
        UiValue::U64(value) => u32::try_from(*value).ok()?,
        UiValue::F64(value)
            if (0.0..=f64::from(u32::MAX)).contains(value) && value.fract() == 0.0 =>
        {
            *value as u32
        }
        _ => return None,
    }))
}

/// Counts extended Unicode grapheme clusters using the same boundary rule as `visible-chars`.
pub fn reveal_grapheme_count(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Returns the first extended Unicode grapheme cluster of `text`, if any.
pub fn next_reveal_grapheme(text: &str) -> Option<&str> {
    text.graphemes(true).next()
}

/// Returns the `index`-th extended Unicode grapheme cluster of `text`, if any.
pub fn reveal_grapheme_at(text: &str, index: usize) -> Option<&str> {
    text.graphemes(true).nth(index)
}

pub(super) fn byte_limit(text: &str, chars: Option<u32>, ratio: Option<f32>) -> Option<usize> {
    let mut count = chars.map_or(usize::MAX, |count| count as usize);
    if let Some(ratio) = ratio.filter(|ratio| ratio.is_finite() && *ratio < 1.0) {
        count = count.min((text.graphemes(true).count() as f32 * ratio.max(0.0)).round() as usize);
    }
    if count == usize::MAX {
        return None;
    }
    text.grapheme_indices(true).nth(count).map(|(byte, _)| byte)
}
