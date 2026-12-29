//! Headless style values and channel invalidation.
use crate::{ChangeDesc, DocByte, MapAssoc, RangeSet};
use std::{ops::Range, sync::Arc};
/// Underline stroke pattern for mark decorations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum UnderlineStyle {
    /// Flat solid underline.
    #[default]
    Solid,
    /// Procedural anti-aliased sine-wave diagnostic squiggle.
    Wavy,
    /// Procedural anti-aliased circular-dot underline.
    Dotted,
    /// Procedural anti-aliased dashed underline.
    Dashed,
}

/// Trait implemented by range values stored inside [`crate::RangeSet`].
pub trait RangeValue: Clone {
    /// Whether an insertion right at `from` stays inside the range.
    fn inclusive_start(&self) -> bool {
        false
    }

    /// Whether an insertion right at `to` stays inside the range.
    fn inclusive_end(&self) -> bool {
        false
    }

    /// Whether this value represents a zero-length point range (`from == to`).
    fn is_point(&self) -> bool {
        false
    }

    /// Sort/bias tie-breaker at equal start offsets (`< 0` before, `>= 0` after).
    fn start_side(&self) -> i32 {
        0
    }

    /// Maps `[from, to]` through `changes`, returning `None` if the entry should be dropped.
    fn map_range(&self, from: usize, to: usize, changes: &ChangeDesc) -> Option<(usize, usize)> {
        if self.is_point() {
            let assoc = if self.start_side() < 0 {
                MapAssoc::Before
            } else {
                MapAssoc::After
            };
            let pos = changes.map_pos_opt(from, assoc)?;
            Some((pos, pos))
        } else {
            changes.map_range(from, to, self.inclusive_start(), self.inclusive_end())
        }
    }
}

/// Unpremultiplied sRGB and alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Rgba8(pub [u8; 4]);
impl Rgba8 {
    /// Wraps the underlying value.
    pub const fn new(value: [u8; 4]) -> Self {
        Self(value)
    }
}
/// Host palette key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct StyleTokenId(pub u32);
impl StyleTokenId {
    /// Wraps the underlying value.
    pub const fn new(value: u32) -> Self {
        Self(value)
    }
}
/// Required invalidation depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StyleClass {
    /// Existing glyph positions can be reused.
    #[default]
    PaintOnly,
    /// Shaping or inline geometry changed.
    MetricAffecting,
}
/// Paint properties independent of layout.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PaintStyle {
    /// Ink override.
    pub foreground: Option<Rgba8>,
    /// Fill override.
    pub background: Option<Rgba8>,
    /// Underline pattern.
    pub underline: Option<UnderlineStyle>,
    /// Strike through text.
    pub strikethrough: bool,
}
/// Properties that can change glyph advances.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct MetricStyle {
    /// Numeric font weight.
    pub weight: Option<u16>,
    /// Italic override.
    pub italic: Option<bool>,
    /// Logical font size.
    pub size: Option<f32>,
    /// Host feature set.
    pub features: Option<StyleTokenId>,
    /// Reserved inline width.
    pub inline_width: Option<f32>,
    /// Caller-supplied identity recovered via `TransformMap::inline_boxes` / `inline_boxes_for_owner`
    /// (underlying `ShapedParagraph::inline_boxes` carries internal slot indices). Defaults to the source byte.
    pub inline_id: Option<u64>,
}
/// A text mark or point inlay.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Decoration {
    /// Ink and fill.
    pub paint: PaintStyle,
    /// Optional shaping overrides.
    pub metrics: Option<MetricStyle>,
    /// Optional inlay label.
    pub label: Option<Arc<str>>,
    /// Paint a point's background across its logical line.
    pub line_highlight: bool,
    /// Paint palette entry.
    pub token: Option<StyleTokenId>,
    /// Extend at the leading edge.
    pub inclusive_start: bool,
    /// Extend at the trailing edge.
    pub inclusive_end: bool,
}
impl Decoration {
    /// A paint-only point anchored to a logical line.
    pub fn line_highlight(color: Rgba8) -> Self {
        Self {
            line_highlight: true,
            paint: PaintStyle {
                background: Some(color),
                ..Default::default()
            },
            ..Default::default()
        }
    }
    /// Foreground mark.
    pub fn syntax(color: Rgba8) -> Self {
        Self {
            paint: PaintStyle {
                foreground: Some(color),
                ..Default::default()
            },
            ..Default::default()
        }
    }
    /// Diagnostic underline.
    pub fn wavy_underline(color: Rgba8) -> Self {
        let mut mark = Self::syntax(color);
        mark.paint.underline = Some(UnderlineStyle::Wavy);
        mark
    }
    /// Inline label with intrinsic width.
    pub fn inlay(label: impl Into<Arc<str>>, fg: Rgba8, bg: Rgba8) -> Self {
        let mut mark = Self::syntax(fg);
        mark.paint.background = Some(bg);
        mark.label = Some(label.into());
        mark
    }
    /// An explicit line point, unless an inline element takes precedence.
    pub fn is_line_highlight(&self) -> bool {
        self.line_highlight && !self.is_inline_box() && !self.is_inlay_label()
    }
    /// An inline reservation, including boxes attached to a label.
    pub fn is_inline_box(&self) -> bool {
        self.metrics
            .as_ref()
            .is_some_and(|m| m.inline_width.is_some())
    }
    /// An inline text label, with or without an additional box.
    pub fn is_inlay_label(&self) -> bool {
        self.label.is_some()
    }
    /// Determines whether glyph geometry may change.
    pub fn style_class(&self) -> StyleClass {
        if self.metrics.is_some() || self.label.is_some() {
            StyleClass::MetricAffecting
        } else {
            StyleClass::PaintOnly
        }
    }
}
impl RangeValue for Decoration {
    fn inclusive_start(&self) -> bool {
        self.inclusive_start
    }
    fn inclusive_end(&self) -> bool {
        self.inclusive_end
    }
    fn is_point(&self) -> bool {
        self.is_line_highlight() || self.is_inlay_label() || self.is_inline_box()
    }
}
/// Conservative union of old and new affected bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecorationChangeSummary {
    /// Bounding interval of changed entries.
    pub touched_bytes: Option<Range<DocByte>>,
    /// Whether to invalidate shaping.
    pub affects_metrics: bool,
}
impl DecorationChangeSummary {
    pub(crate) fn include(&mut self, start: usize, end: usize, class: StyleClass) {
        let r = self
            .touched_bytes
            .get_or_insert(DocByte(start)..DocByte(end));
        r.start = r.start.min(DocByte(start));
        r.end = r.end.max(DocByte(end));
        self.affects_metrics |= class == StyleClass::MetricAffecting;
    }
}
/// Lifetime of a generation-fenced decoration publication.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DecorationChannelKind {
    /// Recomputed by a provider, mapped through edits and history replay.
    #[default]
    Provider,
    /// User-authored marks participate in document history until republished.
    UserTracked,
}
/// Independently replaceable generation-fenced decorations.
#[derive(Debug, Default, Clone)]
pub struct DecorationChannel {
    generation: u64,
    values: Arc<RangeSet<Decoration>>,
    kind: DecorationChannelKind,
    retained: usize,
}
impl DecorationChannel {
    /// Current publication generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Current sorted ranges.
    pub fn values(&self) -> &RangeSet<Decoration> {
        &self.values
    }
    /// Rejects stale generations, including duplicate deliveries.
    pub fn publish(
        &mut self,
        generation: u64,
        values: RangeSet<Decoration>,
    ) -> Option<DecorationChangeSummary> {
        self.publish_as(generation, values, DecorationChannelKind::Provider)
    }
    /// Lifetime of the current publication.
    pub fn kind(&self) -> DecorationChannelKind {
        self.kind
    }
    /// Publish a fresh generation with explicit history participation.
    pub fn publish_as(
        &mut self,
        generation: u64,
        values: RangeSet<Decoration>,
        kind: DecorationChannelKind,
    ) -> Option<DecorationChangeSummary> {
        if generation <= self.generation {
            return None;
        }
        let mut summary = DecorationChangeSummary::default();
        let mut old = self.values.iter().peekable();
        let mut new = values.iter().peekable();
        loop {
            match (old.peek().copied(), new.peek().copied()) {
                (None, None) => break,
                (Some((a, b, d)), Some((x, y, e))) if (a, b) == (x, y) => {
                    if d != e {
                        let metrics_changed = d.metrics != e.metrics || d.label != e.label;
                        summary.include(
                            a,
                            b,
                            if metrics_changed {
                                StyleClass::MetricAffecting
                            } else {
                                StyleClass::PaintOnly
                            },
                        );
                    }
                    old.next();
                    new.next();
                }
                (Some((a, b, d)), next) if next.is_none_or(|(x, y, _)| (a, b) < (x, y)) => {
                    summary.include(a, b, d.style_class());
                    old.next();
                }
                _ => {
                    let (a, b, d) = new.next().unwrap();
                    summary.include(a, b, d.style_class());
                }
            }
        }
        self.generation = generation;
        self.kind = kind;
        // Charge the complete publication conservatively even when chunks are shared.
        self.retained = if kind == DecorationChannelKind::UserTracked {
            values.iter().fold(
                std::mem::size_of::<RangeSet<Decoration>>(),
                |n, (_, _, d)| {
                    n.saturating_add(2 * std::mem::size_of::<Decoration>() + 128)
                        .saturating_add(d.label.as_ref().map_or(0, |s| s.len()))
                },
            )
        } else {
            0
        };
        self.values = Arc::new(values);
        Some(summary)
    }
    pub(crate) fn map(&mut self, desc: &ChangeDesc) {
        self.values = Arc::new(self.values.map(desc));
    }
    pub(crate) fn retained_bytes(&self) -> usize {
        self.retained
    }
}
