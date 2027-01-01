use crate::tree::NodeCapabilities as Caps;
use std::{
    collections::{BTreeMap, BinaryHeap},
    ops::Range,
    sync::Arc,
};

use fret_render::{Color, Icon, Rect, TextureId, UvRect};
use parley::{Affinity, BaselineShift};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    FontFeatureSettings, FontStyle, FontVariationSettings, FontWeight, InlineBox, RichText,
    TextSpan, VerticalAlign, geometry::DisplayMap,
};
use crate::{DirtyFlags, NodeId, NodeKind, TreeError, UiTree};

#[derive(PartialEq)]
pub(super) struct LayoutSpan<'a> {
    pub range: Range<usize>,
    pub family: Option<&'a str>,
    pub lang: Option<&'a str>,
    pub style: Option<FontStyle>,
    pub size: Option<f32>,
    pub letter_spacing: Option<f32>,
    pub word_spacing: Option<f32>,
    pub font_width: Option<f32>,
    pub weight: Option<FontWeight>,
    pub variations: Option<&'a FontVariationSettings>,
    pub features: Option<&'a FontFeatureSettings>,
}

impl RichText {
    pub(super) fn spans_in_display<'a>(
        &'a self,
        map: Option<&DisplayMap>,
        len: usize,
    ) -> impl Iterator<Item = (Range<usize>, &'a TextSpan)> {
        self.spans.iter().filter_map(move |span| {
            self.text.get(span.range.clone())?;
            if span.range.is_empty() {
                return None;
            }
            let range = map.map_or_else(
                || span.range.clone(),
                |map| {
                    map.display_byte(span.range.start, Affinity::Downstream)
                        ..map.display_byte(span.range.end, Affinity::Upstream)
                },
            );
            let range = range.start..range.end.min(len);
            (!range.is_empty()).then_some((range, span))
        })
    }

    pub(super) fn layout_spans<'a>(
        &'a self,
        map: Option<&DisplayMap>,
        len: usize,
    ) -> impl Iterator<Item = LayoutSpan<'a>> {
        self.spans_in_display(map, len).filter_map(|(range, span)| {
            let shape = LayoutSpan {
                range,
                family: span.font_family.as_deref(),
                lang: span.lang.as_deref(),
                style: span.font_style,
                size: span.size.filter(|size| size.is_finite() && *size > 0.0),
                word_spacing: None,
                font_width: None,
                letter_spacing: span.letter_spacing.filter(|spacing| spacing.is_finite()),
                weight: span.weight,
                variations: span.font_variations.as_ref(),
                features: span.font_features.as_ref(),
            };
            (shape.family.is_some()
                || shape.lang.is_some()
                || shape.style.is_some()
                || shape.size.is_some()
                || shape.letter_spacing.is_some()
                || shape.weight.is_some()
                || shape.variations.is_some()
                || shape.features.is_some())
            .then_some(shape)
        })
    }

    /// Compares inline boxes and shaping spans. The caller compares source text and node style
    /// separately when deciding whether to reuse a layout.
    pub fn same_shape(&self, other: &Self) -> bool {
        self.inline_boxes == other.inline_boxes
            && self
                .layout_spans(None, self.text.len())
                .eq(other.layout_spans(None, other.text.len()))
    }
}

/// Sweeps source ranges once, retaining the latest active declaration for each property.
pub(super) fn span_segments<'a, T: 'a, const N: usize>(
    spans: impl Iterator<Item = (Range<usize>, &'a T)>,
    properties: impl Fn(&T) -> [bool; N],
    mut segment: impl FnMut(Range<usize>, [Option<&'a T>; N]),
) {
    let mut spans: SmallVec<[_; 8]> = spans
        .enumerate()
        .filter_map(|(index, (range, span))| {
            let present = properties(span);
            present
                .contains(&true)
                .then_some((range, index, span, present))
        })
        .collect();
    let mut edges: SmallVec<[usize; 16]> = spans
        .iter()
        .flat_map(|(range, ..)| [range.start, range.end])
        .collect();
    edges.sort_unstable();
    edges.dedup();
    spans.sort_unstable_by_key(|(range, ..)| range.start);
    let spans_by_index = spans;
    let mut spans = spans_by_index.iter().peekable();
    let mut active: [BinaryHeap<(usize, usize, usize)>; N] =
        std::array::from_fn(|_| BinaryHeap::new());
    // Heap entries carry the original author order and the sorted span index.
    let mut sorted = 0;
    for pair in edges.windows(2) {
        let byte = pair[0];
        while let Some((range, index, _, present)) =
            spans.next_if(|(range, ..)| range.start <= byte)
        {
            for (heap, present) in active.iter_mut().zip(present) {
                if *present {
                    heap.push((*index, range.end, sorted));
                }
            }
            sorted += 1;
        }
        segment(
            byte..pair[1],
            active.each_mut().map(|heap| {
                while heap.peek().is_some_and(|&(_, end, _)| end <= byte) {
                    heap.pop();
                }
                heap.peek().map(|&(_, _, slot)| spans_by_index[slot].2)
            }),
        );
    }
}

/// An accessible inline slot with retained identity and logical layout geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct RichToken {
    id: u64,
    size: [f32; 2],
    alt: SmolStr,
    baseline: Option<f32>,
    vertical_align: VerticalAlign,
}

impl RichToken {
    /// Unicode object replacement character that occupies the inline box.
    pub const PLACEHOLDER: char = '\u{fffc}';
    /// Word joiner placed on both sides of the replacement character.
    pub const JOINER: char = '\u{2060}';
    /// Source sequence for a non-breaking inline slot. The box index points to
    /// [`Self::PLACEHOLDER`], immediately after the leading [`Self::JOINER`].
    pub const JOINED_SLOT: &str = "\u{2060}\u{fffc}\u{2060}";

    /// Creates a slot with positive finite dimensions in logical pixels and a nonblank
    /// accessible label. Labels cannot contain the reserved placeholder or joiner.
    pub fn new(id: u64, size: [f32; 2], alt: SmolStr) -> Option<Self> {
        Self::valid_metadata(size, &alt).then_some(Self {
            id,
            size,
            alt,
            baseline: None,
            vertical_align: VerticalAlign::BASELINE,
        })
    }

    /// Checks the dimensions and accessible label accepted by [`Self::new`].
    pub fn valid_metadata(size: [f32; 2], alt: &str) -> bool {
        size.into_iter()
            .all(|extent| extent.is_finite() && extent > 0.0)
            && !alt.trim().is_empty()
            && !alt.contains([Self::PLACEHOLDER, Self::JOINER])
    }

    /// Returns the slot ID used to associate geometry with paint.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Returns the width and height in logical pixels.
    pub fn size(&self) -> [f32; 2] {
        self.size
    }

    /// Returns the explicit baseline in logical pixels from the slot's top edge.
    pub fn baseline(&self) -> Option<f32> {
        self.baseline
    }

    /// Returns the vertical placement within the line.
    pub fn vertical_align(&self) -> VerticalAlign {
        self.vertical_align
    }

    /// Overrides the optical baseline with a finite offset from the slot's top edge.
    #[must_use]
    pub fn with_baseline(mut self, baseline: f32) -> Option<Self> {
        if !baseline.is_finite() {
            return None;
        }
        self.baseline = Some(baseline);
        Some(self)
    }

    /// Sets vertical placement within the line. A nonfinite length shift is ignored.
    #[must_use]
    pub fn with_vertical_align(mut self, align: VerticalAlign) -> Self {
        if !matches!(align.shift, BaselineShift::Length(shift) if !shift.is_finite()) {
            self.vertical_align = align;
        }
        self
    }

    /// Borrows the localized text that represents the token in the semantic string.
    pub fn alt(&self) -> &str {
        &self.alt
    }

    /// Layout geometry for the replacement character at `index`.
    pub fn inline_box(&self, index: usize) -> InlineBox {
        InlineBox {
            id: self.id,
            index,
            width: self.size[0],
            height: self.size[1],
            baseline: self.baseline,
            vertical_align: self.vertical_align,
        }
    }

    /// Appends a slot to both the layout and semantic strings in reading order.
    pub fn append(&self, rich: &mut RichText, semantic: &mut String) {
        let index = rich.text.len() + Self::JOINER.len_utf8();
        rich.text = smol_str::format_smolstr!("{}{slot}", rich.text, slot = Self::JOINED_SLOT);
        rich.inline_boxes.push(self.inline_box(index));
        semantic.push_str(self.alt());
    }
}

/// Controls horizontal mirroring of an inline image in right-to-left paragraphs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MirrorPolicy {
    /// Uses the visual as supplied.
    #[default]
    None,
    /// Flips the visual for a right-to-left paragraph.
    Directional,
}

/// Optional progress sweep over a prompt, sampling a transparent ring from an atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoldAction {
    pub(crate) texture: TextureId,
    pub(crate) uv: UvRect,
    pub(crate) tint: Color,
    pub(crate) progress: f32,
}

impl HoldAction {
    /// Uses the supplied texture region and progress for the hold indicator.
    pub const fn new(texture: TextureId, uv: UvRect, tint: Color, progress: f32) -> Self {
        Self {
            texture,
            uv,
            tint,
            progress,
        }
    }

    /// Atlas texture containing the transparent progress ring.
    pub const fn texture(&self) -> TextureId {
        self.texture
    }

    /// Normalized subregion for the ring image.
    pub const fn uv(&self) -> UvRect {
        self.uv
    }

    /// Color multiplied into the sampled ring.
    pub const fn tint(&self) -> Color {
        self.tint
    }

    /// Completed fraction of the sweep, clamped to `0..=1` for paint.
    pub const fn progress(&self) -> f32 {
        self.progress
    }

    /// Sets the progress.
    #[must_use]
    pub const fn with_progress(mut self, progress: f32) -> Self {
        self.progress = progress;
        self
    }
}

/// Paint data for a slot, in its existing layout bounds.
#[derive(Debug, Clone, PartialEq)]
pub enum RichTokenVisual {
    /// Paints an atlas sprite inside the measured slot.
    Sprite {
        /// Texture containing the prompt image.
        texture: TextureId,
        /// Normalized subregion for the prompt image.
        uv: UvRect,
        /// Color multiplied into the prompt image.
        tint: Color,
        /// Whether the image is reflected for right-to-left text.
        mirror: MirrorPolicy,
        /// Optional progress sweep painted over the sprite.
        hold: Option<HoldAction>,
    },
    /// Fits a vector icon inside the measured slot.
    Icon {
        /// Vector paths and intrinsic geometry of the icon.
        icon: Icon,
        /// Ink applied to the vector mask.
        tint: Color,
        /// Whether the icon is reflected for right-to-left text.
        mirror: MirrorPolicy,
    },
    /// Paints a keycap with a text label in the slot.
    Keycap {
        /// Label shaped within the keycap bounds.
        caption: SmolStr,
        /// Background fill of the keycap.
        fill: Color,
        /// Foreground color of the label.
        ink: Color,
    },
    /// Paints a non-focusable muted inlay pill with optional border (e.g. type/parameter hints).
    Inlay {
        /// Label shaped within the inlay chip bounds.
        label: SmolStr,
        /// Background fill of the inlay pill.
        fill: Color,
        /// Border stroke color (`a == 0` omits border).
        border: Color,
        /// Foreground ink of the label.
        ink: Color,
        /// Corner radius in logical pixels.
        radius: f32,
    },
}

/// Paint data associated with a rich-text inline slot by its retained ID.
#[derive(Debug, Clone, PartialEq)]
pub struct RichTokenPaint {
    pub(crate) slot: u64,
    pub(crate) visual: RichTokenVisual,
}

impl RichTokenPaint {
    /// Binds a frame visual to an existing inline slot.
    pub const fn new(slot: u64, visual: RichTokenVisual) -> Self {
        Self { slot, visual }
    }

    /// ID matching the inline box in the source layout.
    pub const fn slot(&self) -> u64 {
        self.slot
    }

    /// Frame paint for the existing slot bounds.
    pub const fn visual(&self) -> &RichTokenVisual {
        &self.visual
    }
}

/// Reusable geometry, accessible text, and paint for a named inline visual.
#[derive(Debug, Clone, PartialEq)]
pub struct RichInlineBinding {
    token: RichToken,
    visual: RichTokenVisual,
}

impl RichInlineBinding {
    /// Creates a binding with the same size and alternative-text constraints as [`RichToken`].
    pub fn new(size: [f32; 2], alt: impl Into<SmolStr>, visual: RichTokenVisual) -> Option<Self> {
        Some(Self {
            token: RichToken::new(0, size, alt.into())?,
            visual,
        })
    }

    /// Overrides the optical baseline with a finite offset from the top edge.
    #[must_use]
    pub fn with_baseline(mut self, baseline: f32) -> Option<Self> {
        self.token = self.token.with_baseline(baseline)?;
        Some(self)
    }

    /// Sets vertical placement within the line. A nonfinite length shift is ignored.
    #[must_use]
    pub fn with_vertical_align(mut self, align: VerticalAlign) -> Self {
        self.token = self.token.with_vertical_align(align);
        self
    }

    /// Instantiates the binding's geometry and alternative text for one slot ID.
    pub fn token(&self, id: u64) -> RichToken {
        RichToken {
            id,
            ..self.token.clone()
        }
    }

    /// Borrows the paint for this binding.
    pub fn visual(&self) -> &RichTokenVisual {
        &self.visual
    }
}

/// Source fragments of one rich-text value, in logical reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RichInlinePart<'a> {
    /// Text to shape and expose to accessibility.
    Text(&'a str),
    /// Name of an entry in the inline catalog.
    Inline(&'a str),
}

/// Accessible text assembled in reading order, including exact byte ranges for
/// adjacent and repeated slots. Pass it intact to [`UiTree::set_rich_inline_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichInlineAlt {
    pub(crate) text: SmolStr,
    slots: Vec<(u64, Range<usize>)>,
}

impl RichInlineAlt {
    /// Borrows the full accessible text without any layout markers.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Associates nonempty, ordered, disjoint UTF-8 byte ranges with slot IDs.
    /// An ID may occur more than once in reading order. Slot text cannot contain layout markers.
    pub fn with_slots(
        text: impl Into<SmolStr>,
        slots: impl IntoIterator<Item = (u64, Range<usize>)>,
    ) -> Option<Self> {
        let text = text.into();
        let slots: Vec<_> = slots.into_iter().collect();
        let mut end = 0;
        for (_, range) in &slots {
            if range.start < end || range.is_empty() {
                return None;
            }
            if text
                .get(range.clone())?
                .contains([RichToken::PLACEHOLDER, RichToken::JOINER])
            {
                return None;
            }
            end = range.end;
        }
        Some(Self { text, slots })
    }

    /// Slot IDs and their accessible byte ranges in reading order.
    pub fn slots(&self) -> &[(u64, Range<usize>)] {
        &self.slots
    }

    pub(crate) fn sanitized(mut self) -> Self {
        if self
            .text
            .contains([RichToken::PLACEHOLDER, RichToken::JOINER])
        {
            self.rewrite(|out, _, part| {
                out.extend(
                    part.chars()
                        .filter(|ch| !matches!(*ch, RichToken::PLACEHOLDER | RichToken::JOINER)),
                )
            });
        }
        self
    }

    fn replace_slot(&mut self, slot: u64, alt: &str) -> bool {
        if !self
            .slots
            .iter()
            .any(|(key, range)| *key == slot && &self.text[range.clone()] != alt)
        {
            return false;
        }
        self.rewrite(|out, key, part| out.push_str(if key == Some(slot) { alt } else { part }));
        true
    }

    // Read original offsets once, even when several occurrences change length.
    fn rewrite(&mut self, mut append: impl FnMut(&mut String, Option<u64>, &str)) {
        let mut out = String::with_capacity(self.text.len());
        let mut cursor = 0;
        for (id, range) in &mut self.slots {
            append(&mut out, None, &self.text[cursor..range.start]);
            let start = out.len();
            append(&mut out, Some(*id), &self.text[range.clone()]);
            cursor = range.end;
            *range = start..out.len();
        }
        append(&mut out, None, &self.text[cursor..]);
        self.text = out.into();
    }
}

impl<T: Into<SmolStr>> From<T> for RichInlineAlt {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            slots: Vec::new(),
        }
    }
}

impl std::ops::Deref for RichInlineAlt {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq<&str> for RichInlineAlt {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Host-provided catalog of reusable inline bindings.
#[derive(Debug, Clone, Default)]
pub struct RichInlineCatalog {
    bindings: BTreeMap<SmolStr, RichInlineBinding>,
}

impl RichInlineCatalog {
    /// Registers a binding and returns the previous entry for that name, if any.
    pub fn register(
        &mut self,
        name: impl Into<SmolStr>,
        binding: RichInlineBinding,
    ) -> Option<RichInlineBinding> {
        self.bindings.insert(name.into(), binding)
    }

    /// Finds a binding by name.
    pub fn get(&self, name: &str) -> Option<&RichInlineBinding> {
        self.bindings.get(name)
    }

    /// Replaces the visual for future assemblies. Returns whether the entry changed.
    /// Use [`UiTree::set_rich_token_visual`] to update an already mounted slot directly.
    pub fn set_visual(&mut self, name: &str, visual: RichTokenVisual) -> bool {
        let Some(binding) = self.bindings.get_mut(name) else {
            return false;
        };
        if binding.visual == visual {
            return false;
        }
        binding.visual = visual;
        true
    }

    /// Assembles geometry, accessible text, and paint for [`UiTree::set_rich_inline_text`].
    /// Slot IDs start at zero in logical inline order, independent of byte indices and bidi
    /// reordering. Reserved object markers in literal fragments are discarded. Returns
    /// `None` if a referenced binding is missing.
    pub fn assemble<'a>(
        &self,
        parts: impl IntoIterator<Item = RichInlinePart<'a>>,
    ) -> Option<(RichText, RichInlineAlt, Vec<RichTokenPaint>)> {
        let mut text = String::new();
        let mut semantic = String::new();
        let mut slots = Vec::new();
        let mut inline_boxes = Vec::new();
        let mut paints = Vec::new();
        for part in parts {
            match part {
                RichInlinePart::Text(fragment) => {
                    let start = text.len();
                    text.extend(
                        fragment.chars().filter(|ch| {
                            !matches!(*ch, RichToken::PLACEHOLDER | RichToken::JOINER)
                        }),
                    );
                    semantic.push_str(&text[start..]);
                }
                RichInlinePart::Inline(name) => {
                    let binding = self.get(name)?;
                    let token = binding.token(inline_boxes.len() as u64);
                    inline_boxes.push(token.inline_box(text.len() + RichToken::JOINER.len_utf8()));
                    text.push_str(RichToken::JOINED_SLOT);
                    let start = semantic.len();
                    semantic.push_str(token.alt());
                    slots.push((token.id(), start..semantic.len()));
                    paints.push(RichTokenPaint {
                        slot: token.id(),
                        visual: binding.visual().clone(),
                    });
                }
            }
        }
        Some((
            RichText {
                text: text.into(),
                spans: Vec::new(),
                inline_boxes,
            },
            RichInlineAlt {
                text: semantic.into(),
                slots,
            },
            paints,
        ))
    }
}

/// A link projected from a styled text span, resolved to a logical source range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichSpan {
    pub(crate) range: Range<usize>,
    pub(crate) link_id: SmolStr,
}

impl RichSpan {
    /// Identifies a link in the source text by its UTF-8 byte range.
    pub const fn new(range: Range<usize>, link_id: SmolStr) -> Self {
        Self { range, link_id }
    }

    /// Half-open UTF-8 source range of the link.
    pub const fn range(&self) -> Range<usize> {
        self.range.start..self.range.end
    }

    /// Link identifier from the authored span.
    pub const fn link_id(&self) -> &SmolStr {
        &self.link_id
    }
}

/// A hit on a rich-text link with geometry for the shaped fragment.
#[derive(Debug, Clone, PartialEq)]
pub struct RichSpanHit {
    pub(crate) span: RichSpan,
    pub(crate) bounds: Rect,
}

impl RichSpanHit {
    /// Takes the hit link identifier without cloning its text.
    pub fn into_link_id(self) -> SmolStr {
        self.span.link_id
    }

    /// Pairs a link with its shaped fragment bounds.
    pub const fn new(span: RichSpan, bounds: Rect) -> Self {
        Self { span, bounds }
    }

    /// Logical link identity and source range.
    pub const fn span(&self) -> &RichSpan {
        &self.span
    }

    /// Shaped cluster bounds in node-local logical pixels, suitable as a tooltip anchor.
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Projects the hit rectangle into the surface's logical coordinates for overlay placement.
    pub fn surface_bounds(&self, tree: &UiTree, node: NodeId) -> Option<Rect> {
        let bounds = tree.bounds(node)?;
        tree.node_to_surface(node)?
            .bounds(self.bounds.translated([bounds.x, bounds.y]))
    }
}

impl UiTree {
    /// Applies inline geometry, accessible text, and paint to a live node. A change to
    /// the visuals alone only invalidates paint.
    ///
    /// # Errors
    ///
    /// Returns a tree error if the node is missing or a kind change would interrupt composition.
    pub fn set_rich_inline_text(
        &mut self,
        id: NodeId,
        rich: RichText,
        semantic: impl Into<RichInlineAlt>,
        paints: Vec<RichTokenPaint>,
    ) -> Result<(), TreeError> {
        if !matches!(self.kind(id), Some(NodeKind::RichText(current)) if **current == rich) {
            self.set_kind(id, NodeKind::RichText(Arc::new(rich)))?;
        }
        self.node_mut(id)?
            .set_rich_inline_alt(Some(semantic.into()))?;
        let current = self
            .text_styles
            .get(id)
            .and_then(|style| style.inline_token_paints.as_deref())
            .unwrap_or_default();
        if current != paints.as_slice()
            && let Some(entry) = self.text_styles.entry(id)
        {
            self.links[id].note(Caps::TEXT);
            entry.or_default().inline_token_paints = (!paints.is_empty()).then(|| paints.into());
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
        Ok(())
    }

    /// Rebinds geometry, paint and the accessible segment from [`RichInlineCatalog::assemble`].
    /// Plain, independently localized alternatives have no slot boundaries and are preserved.
    /// An explicit semantic label masks the derived alternative until cleared.
    /// Returns whether any slot property changed.
    ///
    /// # Errors
    ///
    /// Returns a tree error if the node is missing or its text is composing during a geometry update.
    pub fn bind_rich_inline_slot(
        &mut self,
        id: NodeId,
        slot: u64,
        binding: &RichInlineBinding,
    ) -> Result<bool, TreeError> {
        let NodeKind::RichText(rich) = self.kind(id).ok_or(TreeError::MissingNode)? else {
            return Ok(false);
        };
        let token = binding.token(slot);
        let mut matching = rich
            .inline_boxes
            .iter()
            .filter(|item| item.id == slot)
            .peekable();
        if matching.peek().is_none() {
            return Ok(false);
        }
        let geometry_changed = matching.any(|item| token.inline_box(item.index) != *item);
        if geometry_changed {
            let mut updated = (**rich).clone();
            for item in updated
                .inline_boxes
                .iter_mut()
                .filter(|item| item.id == slot)
            {
                *item = token.inline_box(item.index);
            }
            self.set_kind(id, NodeKind::RichText(Arc::new(updated)))?;
        }
        let paint_changed = self.set_rich_token_visual(id, slot, binding.visual().clone());
        let alt_changed = self.rebind_inline_alt(id, slot, token.alt());
        Ok(geometry_changed || paint_changed || alt_changed)
    }

    fn rebind_inline_alt(&mut self, id: NodeId, slot: u64, alt: &str) -> bool {
        let Some(template) = self.inline_text_alt.get_mut(id) else {
            return false;
        };
        if !template.replace_slot(slot, alt) {
            return false;
        }
        self.mark_semantics(id);
        true
    }

    /// Replaces paint for one slot while preserving its measured geometry.
    pub fn set_rich_token_visual(
        &mut self,
        id: NodeId,
        slot: u64,
        visual: RichTokenVisual,
    ) -> bool {
        if !matches!(self.kind(id), Some(NodeKind::RichText(rich))
            if rich.inline_boxes.iter().any(|inline| inline.id == slot))
        {
            return false;
        }
        self.note(id, Caps::TEXT);
        let Some(entry) = self.text_styles.entry(id) else {
            return false;
        };
        let style = entry.or_default();
        let paints = style.inline_token_paints.as_deref().unwrap_or_default();
        if let Some(index) = paints.iter().position(|paint| paint.slot == slot) {
            if paints[index].visual == visual {
                return false;
            }
            if let Some(paints) = &mut style.inline_token_paints {
                Arc::make_mut(paints)[index].visual = visual;
            }
        } else {
            let mut paints = paints.to_vec();
            paints.push(RichTokenPaint { slot, visual });
            style.inline_token_paints = Some(paints.into());
        }
        self.mark_dirty(id, DirtyFlags::PAINT);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_repeated_alternatives_keep_distinct_byte_ranges() {
        let mut catalog = RichInlineCatalog::default();
        let visual = RichTokenVisual::Keycap {
            caption: "A".into(),
            fill: Color::BLACK,
            ink: Color::WHITE,
        };
        catalog.register(
            "a",
            RichInlineBinding::new([20., 12.], "A", visual).unwrap(),
        );
        use RichInlinePart::{Inline, Text};
        let (_, mut alt, _) = catalog
            .assemble([Text("A"), Inline("a"), Inline("a"), Text("A")])
            .unwrap();
        alt.replace_slot(0, "确认");
        alt.replace_slot(1, "Space");
        assert_eq!(alt.as_str(), "A确认SpaceA");
        alt.replace_slot(0, "A");
        alt.replace_slot(1, "○");
        assert_eq!(alt.as_str(), "AA○A");
    }
}
