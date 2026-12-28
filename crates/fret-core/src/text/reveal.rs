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

pub(super) fn byte_limit(text: &str, reveal: RevealLimit) -> Option<usize> {
    let count = match reveal {
        RevealLimit::Chars(n) => n as usize,
        RevealLimit::Ratio(r) if (0.0..1.0).contains(&r) => {
            (reveal_grapheme_count(text) as f32 * r).round() as usize
        }
        RevealLimit::All | RevealLimit::Ratio(_) => return None,
    };
    text.grapheme_indices(true).nth(count).map(|(byte, _)| byte)
}
