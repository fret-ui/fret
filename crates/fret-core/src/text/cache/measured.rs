mod break_units;
pub(super) use break_units::BreakUnits;
use std::sync::Arc;

use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    AvailableSpace, LayoutKey, Length, MeasuredText, ResolvedTextStyle, TextContent, TextDirection,
    TextStyle, entries::Entries, spilled_bytes,
};

#[derive(Clone, Copy)]
pub(super) struct MeasureInput<'a> {
    pub(super) text: &'a str,
    pub(super) style: ResolvedTextStyle<'a>,
    pub(super) scale: f32,
    font_rev: u64,
}

impl<'a> MeasureInput<'a> {
    /// Callers supply the default public presentation, without an editor or placeholder.
    pub(super) fn new(
        content: TextContent<'a>,
        style: ResolvedTextStyle<'a>,
        scale: f32,
        font_rev: u64,
        variations: &'a mut crate::text::FontVariationSettings,
    ) -> Option<Self> {
        let TextContent::Plain(text) = content else {
            return None;
        };
        if style.reveal != crate::text::RevealLimit::All
            || style.text_effect.is_some()
            || style.text_modifier_range.is_some()
            || !style.inline_token_paints.is_empty()
        {
            return None;
        }
        let (style, scale) = style.normalized(scale, variations);
        Some(Self {
            text,
            style,
            scale,
            font_rev,
        })
    }

    fn matches_style(self, style: &TextStyle) -> bool {
        style.font_size == Length::Px(self.style.font_size)
            && style.resolved(self.style.font_size) == self.style
    }
}

fn smol_str_heap_bytes(s: &SmolStr) -> usize {
    if s.is_heap_allocated() {
        (2 * size_of::<usize>() + s.len()).next_multiple_of(align_of::<usize>())
    } else {
        0
    }
}

pub(super) fn style_heap_bytes(style: &TextStyle) -> usize {
    smol_str_heap_bytes(&style.font_family)
        + style.locale.as_ref().map_or(0, smol_str_heap_bytes)
        + spilled_bytes(&style.font_features)
        + spilled_bytes(&style.font_variations)
}

pub(super) fn style_bytes(style: &TextStyle) -> usize {
    size_of::<TextStyle>() + 2 * size_of::<usize>() + style_heap_bytes(style)
}

#[derive(Clone, Copy)]
pub(super) enum SingleLineFit {
    Unwrapped,
    AtLeast(f32),
}

#[derive(Clone, Copy, Default)]
pub(super) struct Metrics {
    pub(super) same_lines: Option<(SameLines, f32, MeasuredText)>,
    // Exact physical constraint when an interval cannot be proved.
    pub(super) definite: Option<(super::WidthKey, MeasuredText)>,
    pub(super) single_line: Option<(SingleLineFit, MeasuredText)>,
    pub(super) intrinsic: [Option<MeasuredText>; 2],
}

/// Physical widths for which the greedy breaker makes the same decisions.
/// Only unconditional hanging spaces at soft breaks may exceed the lower bound.
#[derive(Clone, Copy, Debug)]
pub(super) struct SameLines {
    widest: f32,
    max_same_width: f32,
    source_advances: bool,
}

impl SameLines {
    /// Take the advances from the unbroken shape (or a previously verified
    /// reflow). Parley can reshape at unsafe boundaries. A changed advance,
    /// split ligature or nontrivial grapheme invalidates the widening proof.
    pub(super) fn reflow(
        original: &mut Vec<u32>,
        layout: &mut super::TextLayout,
        width: super::WidthKey,
        style: &TextStyle,
        text: Option<&str>,
        source_advances: bool,
    ) -> Option<Self> {
        use crate::text::{Alignment, OverflowWrap, WordBreak};
        let text = text.filter(|text| {
            style.alignment == Alignment::Start
                && style.wrap
                && style.white_space.wraps()
                && style.word_break != WordBreak::BreakAll
                && style.overflow_wrap == OverflowWrap::Normal
                && !layout.is_rtl()
                && !style.text_overflow.is_ellipsis()
                && !text.contains('\u{ad}')
        });
        original.clear();
        if width.is_some()
            && source_advances
            && style.letter_spacing == 0.
            && style.word_spacing == 0.
            && let Some(text) = text
        {
            for cluster in layout
                .lines()
                .flat_map(|l| l.runs())
                .flat_map(|r| r.clusters())
            {
                // Keep the reusable proof scratch bounded even for untrusted paragraphs.
                if original.len() == 4096
                    || cluster.is_rtl()
                    || cluster.is_ligature_start()
                    || cluster.is_ligature_continuation()
                    || text
                        .get(cluster.text_range())
                        .is_none_or(|s| s.chars().count() != 1)
                    || !cluster.advance().is_finite()
                    || cluster.advance() < 0.
                    || cluster.glyphs().any(|g| g.advance < 0.)
                {
                    original.clear();
                    break;
                }
                original.push(cluster.advance().to_bits());
            }
        }
        super::break_text_lines(layout, width);
        let text = text?;
        let limit = width.map_or(f32::INFINITY, f32::from_bits);
        let widest = layout.full_width();
        if !(widest > 0. && widest.is_finite()) || !super::monotone_advances(layout) {
            return None;
        }
        let source_advances = width.is_none()
            || (!original.is_empty()
                && layout
                    .lines()
                    .flat_map(|l| l.runs())
                    .flat_map(|r| r.clusters())
                    .map(|c| c.advance().to_bits())
                    .eq(original.iter().copied()));
        let required = (source_advances && width.is_some() && layout.len() > 1)
            .then(|| Self::required_width(layout, text))
            .flatten();
        let widest = required.unwrap_or(widest);
        // An overflowing line can leave an empty interval. Preserve its source
        // verification for the next reflow, without admitting any width hits.
        let max_same_width = if widest > limit {
            limit
        } else if layout.len() == 1 || width.is_none() {
            f32::INFINITY
        } else if required.is_some() {
            Self::upper(layout, text).unwrap_or(limit).max(limit)
        } else {
            limit
        };
        Some(Self {
            widest,
            max_same_width,
            source_advances,
        })
    }

    pub(super) fn verified(self) -> bool {
        self.source_advances
    }

    fn required_width(layout: &super::TextLayout, text: &str) -> Option<f32> {
        let mut required = 0_f32;
        for line in layout.lines() {
            let metrics = line.metrics();
            let soft = line.break_reason() == parley::layout::BreakReason::Regular;
            // At a soft break Parley appends overflowing spaces unconditionally.
            // Reproduce the pen before that suffix rather than subtracting rounded advances.
            let mut pen = 0.;
            let mut ink = 0.;
            for c in line.runs().flat_map(|run| run.clusters()) {
                pen += c.advance();
                if !soft || metrics.hanging_advance == 0. || text.get(c.text_range())? != " " {
                    ink = pen;
                }
            }
            if pen != metrics.advance || pen - ink > metrics.hanging_advance {
                return None;
            }
            required = required.max(ink);
        }
        Some(required)
    }

    fn upper(layout: &super::TextLayout, text: &str) -> Option<f32> {
        use parley::layout::BreakReason;
        let mut upper = f32::INFINITY;
        for (line, next) in layout.lines().zip(layout.lines().skip(1)) {
            match line.break_reason() {
                BreakReason::Explicit => continue,
                BreakReason::Regular => (),
                _ => return None,
            }
            // UAX #14 LB28 forbids a break between adjacent Latin letters.
            // Elsewhere (including CJK) only claim the first cluster. Accumulate
            // in breaker order, starting at the full pen including whitespace.
            let mut pen = line.metrics().advance;
            for (i, c) in next.runs().flat_map(|r| r.clusters()).enumerate() {
                let token = text.get(c.text_range())?;
                let letter = token.len() == 1 && token.as_bytes()[0].is_ascii_alphabetic();
                if i != 0 && !letter {
                    break;
                }
                if c.is_space_or_nbsp() || c.is_hard_line_break() || c.is_rtl() {
                    return None;
                }
                pen += c.advance();
                if !letter {
                    break;
                }
            }
            // Equality fits. Round down on both sides of the subtraction so
            // adding the breaker's tolerance cannot round back to the pen.
            upper = upper.min((pen.next_down() - super::LAYOUT_WIDTH_FLOAT_TOLERANCE).next_down());
        }
        Some(upper)
    }

    pub(super) fn fits(self, width: f32) -> bool {
        (self.widest..=self.max_same_width).contains(&width)
    }
}

fn physical_width(width: f32) -> super::WidthKey {
    width.is_finite().then(|| width.max(0.).to_bits())
}

impl Metrics {
    pub(super) fn merge(&mut self, shared: Self) {
        for (local, other) in self.intrinsic.iter_mut().zip(shared.intrinsic) {
            *local = local.or(other);
        }
        self.definite = shared.definite.or(self.definite);
        self.single_line = self.single_line.or(shared.single_line);
        self.same_lines = shared.same_lines.or(self.same_lines);
    }

    pub(super) fn get(self, width: AvailableSpace, scale: f32) -> Option<MeasuredText> {
        match width {
            AvailableSpace::MinContent => self.intrinsic[0],
            AvailableSpace::MaxContent => self.intrinsic[1],
            AvailableSpace::Definite(width) => {
                let width = width * scale;
                if let Some((key, size)) = self.definite
                    && key == physical_width(width)
                {
                    return Some(size);
                }
                if let Some((range, _, size)) = self.same_lines
                    && range.fits(width)
                {
                    return Some(size);
                }
                let (fit, size) = self.single_line?;
                (match fit {
                    SingleLineFit::Unwrapped => true,
                    SingleLineFit::AtLeast(min) => {
                        !width.is_finite() || width + super::LAYOUT_WIDTH_FLOAT_TOLERANCE >= min
                    }
                })
                .then_some(size)
            }
        }
    }

    // A proof already stores the current result. Use the other slot for the
    // previous width so a resize reversal needs neither a shape nor a reflow.
    pub(super) fn record_wrap(&mut self, width: f32, size: MeasuredText, range: Option<SameLines>) {
        if !width.is_finite() || width < 0. {
            self.definite = Some((physical_width(width), size));
            return;
        }
        let range = range.filter(|r| r.fits(width)).unwrap_or(SameLines {
            widest: width,
            max_same_width: width,
            source_advances: false,
        });
        let (_, previous, result) = self
            .same_lines
            .replace((range, width, size))
            .unwrap_or((range, width, size));
        self.definite = Some((physical_width(previous), result));
    }

    pub(super) fn record(&mut self, width: AvailableSpace, scale: f32, size: MeasuredText) {
        match width {
            AvailableSpace::MinContent => self.intrinsic[0] = Some(size),
            AvailableSpace::MaxContent => self.intrinsic[1] = Some(size),
            AvailableSpace::Definite(width) => {
                self.definite = Some((physical_width(width * scale), size));
            }
        }
    }
}

// A template owns no shape, source string, or glyphs. Non-digits stay in
// place, so adjacent runs and punctuation cannot alias a different break map.
const TEMPLATE_BYTES: usize = 256;
const TEMPLATE_COUNT: usize = 64;

struct EquivalentMetrics {
    normalized: SmallVec<[u8; TEMPLATE_BYTES]>,
    style: TextStyle,
    scale: f32,
    revision: u64,
    metrics: Metrics,
}

#[derive(Default)]
pub(super) struct MeasuredTemplates(Vec<EquivalentMetrics>);

fn normalize(byte: u8) -> u8 {
    if byte.is_ascii_digit() { b'0' } else { byte }
}

impl MeasuredTemplates {
    pub(super) fn bytes(&self) -> usize {
        self.0.capacity() * size_of::<EquivalentMetrics>()
    }

    pub(super) fn eligible(input: MeasureInput<'_>) -> bool {
        let style = input.style;
        style.direction != TextDirection::Rtl
            && input.text.len() <= TEMPLATE_BYTES
            && style.font_family.len() <= 22
            && style.locale.is_none_or(|l| l.len() <= 22)
            && style.decoration == Default::default()
            && style.gradient.is_none()
            && style.shadow.is_none()
            && style.stroke.is_none()
            && input.text.bytes().any(|b| b.is_ascii_digit())
    }

    pub(super) fn find(&self, input: MeasureInput<'_>) -> Option<usize> {
        self.0.iter().position(|t| {
            t.revision == input.font_rev
                && t.scale == input.scale
                && t.normalized.len() == input.text.len()
                && input
                    .text
                    .bytes()
                    .map(normalize)
                    .eq(t.normalized.iter().copied())
                && input.matches_style(&t.style)
        })
    }

    pub(super) fn peek(
        &self,
        input: MeasureInput<'_>,
        width: AvailableSpace,
    ) -> Option<MeasuredText> {
        self.0
            .get(self.find(input)?)?
            .metrics
            .get(width, input.scale)
    }

    pub(super) fn get(
        &mut self,
        index: usize,
        width: AvailableSpace,
        metrics: &mut Metrics,
    ) -> Option<MeasuredText> {
        let t = &self.0[index];
        metrics.merge(t.metrics);
        let size = metrics.get(width, t.scale)?;
        self.0[..=index].rotate_right(1);
        Some(size)
    }

    pub(super) fn store(
        &mut self,
        index: Option<usize>,
        input: MeasureInput<'_>,
        metrics: Metrics,
    ) {
        if let Some(i) = index {
            self.0[..=i].rotate_right(1);
            self.0[0].metrics = metrics;
        } else {
            if self.0.len() == TEMPLATE_COUNT {
                self.0.pop();
            }
            self.0.insert(
                0,
                EquivalentMetrics {
                    normalized: input.text.bytes().map(normalize).collect(),
                    style: input.style.to_cached(),
                    scale: input.scale,
                    revision: input.font_rev,
                    metrics,
                },
            );
        }
    }
}

// Share the complete shaping context, keeping revision and scale out of
// every sparse node bucket without reducing inline text capacity.
struct MeasuredStyle {
    style: TextStyle,
    font_rev: u64,
    scale: f32,
}

impl MeasuredStyle {
    fn matches(&self, input: MeasureInput<'_>) -> bool {
        self.font_rev == input.font_rev
            && self.scale == input.scale
            && input.matches_style(&self.style)
    }

    fn bytes(&self) -> usize {
        style_bytes(&self.style) + (size_of::<Self>() - size_of::<TextStyle>())
    }
}

pub(super) struct MeasuredEntry {
    pub(super) units: Option<Arc<BreakUnits>>,
    text: SmallVec<[u8; 24]>,
    style: Arc<MeasuredStyle>,
    changing_misses: u8,
    // Keep the large measurement history out of empty hash buckets. Reuse
    // its storage across edits and scale changes of the same node.
    pub(super) metrics: Box<Metrics>,
}

impl super::entries::SharedPayload for MeasuredEntry {
    fn has_projection(&self) -> bool {
        self.units.is_some()
    }

    fn shared_payload(&self) -> (usize, bool) {
        (self.style.bytes(), Arc::strong_count(&self.style) == 1)
    }
}

impl MeasuredEntry {
    pub(super) fn changing_misses(&self, input: MeasureInput<'_>, miss: bool) -> u8 {
        self.changing_misses.saturating_add(u8::from(
            miss && self.text.as_slice() != input.text.as_bytes(),
        ))
    }

    pub(super) fn matches(&self, input: MeasureInput<'_>) -> bool {
        self.text.as_slice() == input.text.as_bytes() && self.style.matches(input)
    }

    pub(super) fn store(
        entries: &mut Entries<Self>,
        key: LayoutKey,
        input: MeasureInput<'_>,
        metrics: Metrics,
        changing_misses: u8,
    ) -> bool {
        if let Some(entry) = entries.get_mut(key).filter(|entry| entry.matches(input)) {
            *entry.metrics = metrics;
            entries.touch(key);
            return true;
        }
        let mut previous = entries.remove(key);
        if let Some(old) = previous.as_mut()
            && input.matches_style(&old.style.style)
            && let Some(style) = Arc::get_mut(&mut old.style)
        {
            style.scale = input.scale;
            style.font_rev = input.font_rev;
        }
        let style = previous
            .as_ref()
            .filter(|entry| entry.style.matches(input))
            .or_else(|| entries.newest().filter(|entry| entry.style.matches(input)))
            .map_or_else(
                || {
                    Arc::new(MeasuredStyle {
                        style: input.style.to_cached(),
                        font_rev: input.font_rev,
                        scale: input.scale,
                    })
                },
                |entry| Arc::clone(&entry.style),
            );
        // Reuse spilled text storage when a warmed label changes its value every frame.
        let (mut text, mut history) =
            previous.map_or_else(Default::default, |entry| (entry.text, entry.metrics));
        *history = metrics;
        text.clear();
        // Static paragraphs pay for one exact spill. Subsequent appends amortize growth.
        if text.spilled() {
            text.reserve(input.text.len());
        } else {
            text.reserve_exact(input.text.len());
        }
        text.extend_from_slice(input.text.as_bytes());
        let payload_bytes = spilled_bytes(&text) + size_of::<Metrics>();
        entries.insert(
            key,
            Self {
                units: None,
                text,
                style,
                changing_misses,
                metrics: history,
            },
            payload_bytes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NodeKind, NodeStyle, UiTree,
        text::{
            Alignment, RichText, TextBoxTrim, TextDirection, TextOverflow, TextPresentation,
            WhiteSpace,
            cache::{CachedTextLayout, PrepareUse, TextLayoutCache},
        },
    };

    const LABEL: &str = "The quick brown fox crosses the quiet field under a cloudless sky.";

    fn cache(bytes: usize) -> TextLayoutCache {
        let mut cache = TextLayoutCache::with_budget(bytes);
        assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        cache
    }

    #[test]
    fn repeated_short_labels_remount_without_node_lru_churn() {
        for with_font in [false, true] {
            let mut cache = TextLayoutCache::new();
            if with_font {
                assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
            }
            let style = TextStyle::default();
            let style = style.resolved(14.);
            let width = AvailableSpace::Definite(300.);
            let mut expected = Vec::new();
            let labels = (0..208)
                .map(|i| {
                    format!(
                        "Author {}{}",
                        char::from(b'A' + i / 26),
                        char::from(b'A' + i % 26)
                    )
                })
                .collect::<Vec<_>>();
            for pass in 0..2 {
                let mut tree = UiTree::new();
                for i in 0..15_000 {
                    let label = labels[i % labels.len()].as_str();
                    let id = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
                    let key = (tree.id(), id);
                    let size = cache.measure_intrinsic(key, label, style, width, 1.25);
                    if pass == 0 && i < labels.len() {
                        expected.push(size);
                    } else {
                        assert_eq!(size, expected[i % labels.len()]);
                        assert!(cache.measured.get(key).is_none());
                    }
                    assert!(cache.measured.used_bytes() <= cache.measured.budget());
                    assert!(cache.entries.used_bytes() <= cache.entry_budget());
                    if i == 14_999 {
                        let mut variations = crate::text::FontVariationSettings::new();
                        let input = MeasureInput::new(
                            label.into(),
                            style,
                            1.25,
                            cache.font_db_rev(),
                            &mut variations,
                        )
                        .unwrap();
                        assert_eq!(cache.paint_metrics(key, input, width).unwrap().size, size);
                    }
                }
                assert!(cache.measured.len() <= labels.len());
                if !with_font {
                    assert_eq!(cache.shaper.numeric_profiles.probes, 1);
                }
                let id = tree.spawn(NodeKind::Text("private".into()), NodeStyle::default());
                for presentation in [
                    TextPresentation {
                        mask: Some('*'),
                        ..Default::default()
                    },
                    TextPresentation {
                        editable: true,
                        ..Default::default()
                    },
                ] {
                    cache.measure_leaf(
                        (tree.id(), id),
                        "private".into(),
                        style,
                        (width, 1.25),
                        (presentation, None, true, false),
                    );
                    let pool = &mut cache.shaper.short_layouts;
                    let slot = pool.metrics_slot("private", style, 1.25).unwrap();
                    assert!(pool.find(slot, "private", style, 1.25).is_none());
                    assert!(cache.measured.get((tree.id(), id)).is_none());
                }
            }
        }
    }

    #[test]
    fn normalized_style_is_charged_until_its_last_resident_leaves() {
        let mut tree = UiTree::new();
        let mut cache = TextLayoutCache::new();
        let style = TextStyle::default();
        let [first, second] = ["abc", "xyz"].map(|label| {
            let key = (
                tree.id(),
                tree.spawn(NodeKind::Text(label.into()), NodeStyle::default()),
            );
            cache.measure_intrinsic(
                key,
                label,
                style.resolved(14.),
                AvailableSpace::MaxContent,
                1.,
            );
            key
        });
        let entries = &mut cache.measured;
        let charge = entries.get(first).unwrap().style.bytes();
        let both = entries.used_bytes();
        entries.remove(first);
        assert_eq!(2 * entries.used_bytes(), both + charge);
        entries.remove(second);
        assert_eq!(entries.used_bytes(), 0);
    }

    #[test]
    fn wrapped_digit_metrics_survive_width_changes_and_template_eviction() {
        let style = TextStyle::default().with(|s| {
            s.font_family = "Ahem".into();
            s.word_break = crate::text::WordBreak::BreakAll;
        });
        for count in [2, TEMPLATE_COUNT + 1] {
            let mut cache = TextLayoutCache::new();
            assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
            let mut tree = UiTree::new();
            let rows = (0..count)
                .map(|i| {
                    let label = if count == 2 {
                        ["1111", "2222"][i].to_owned()
                    } else {
                        "1".repeat(i + 4)
                    };
                    let node =
                        tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
                    (
                        (tree.id(), node),
                        label,
                        AvailableSpace::Definite(if i % 2 == 0 { 12. } else { 24. }),
                    )
                })
                .collect::<Vec<_>>();
            let measure = |cache: &mut TextLayoutCache, i: usize| {
                let (key, label, width) = &rows[i];
                cache.measure_intrinsic(*key, label.as_str(), style.resolved(12.), *width, 1.)
            };
            let expected = (0..count)
                .map(|i| measure(&mut cache, i))
                .collect::<Vec<_>>();
            assert!(expected[0].1 > expected[1].1);
            assert_eq!(
                cache.shaper.templates.0.len(),
                if count == 2 { 1 } else { TEMPLATE_COUNT }
            );
            let shapes = cache.shape_count();
            for _ in 0..3 {
                for (i, size) in expected.iter().enumerate() {
                    assert_eq!(measure(&mut cache, i), *size);
                }
            }
            assert_eq!(cache.shape_count(), shapes, "{count} counters");
        }
    }

    #[test]
    fn clipped_digit_templates_keep_both_widths_across_frame_binds() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        let label = "12345678";
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text(label.into()), NodeStyle::default()),
        );
        let style = TextStyle::default().with(|s| {
            s.font_family = "Ahem".into();
            s.word_break = crate::text::WordBreak::BreakAll;
            s.max_lines = std::num::NonZeroU32::new(1);
        });
        let frame = |cache: &mut TextLayoutCache, width| {
            cache.bind_tree(&tree, 1.);
            cache.measure_intrinsic(
                key,
                label,
                style.resolved(10.),
                AvailableSpace::Definite(width),
                1.,
            )
        };
        let widths = [25., 45.];
        let sizes = widths.map(|width| frame(&mut cache, width));
        assert_ne!(sizes[0], sizes[1]);
        assert_eq!(cache.shaper.templates.0.len(), 1);
        assert_eq!(cache.measured.len(), 0);
        let shapes = cache.shape_count();
        let warm = allocation_counter::measure(|| {
            for _ in 0..8 {
                for (width, size) in widths.into_iter().zip(sizes) {
                    assert_eq!(frame(&mut cache, width), size);
                    assert!(cache.measure_scratch.is_some());
                }
            }
        });
        assert_eq!(cache.shape_count(), shapes);
        assert_eq!((warm.count_total, warm.bytes_total), (0, 0));
    }

    #[test]
    fn streaming_text_grows_geometrically_after_the_first_spill() {
        let mut tree = UiTree::new();
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text("".into()), NodeStyle::default()),
        );
        let mut entries = Entries::new(64 * 1024);
        let style = TextStyle::default();
        let mut text = String::with_capacity(4096);
        let mut append = |entries: &mut Entries<MeasuredEntry>| {
            text.push('a');
            let input = MeasureInput {
                text: &text,
                style: style.resolved(12.),
                scale: 1.,
                font_rev: 0,
            };
            assert!(MeasuredEntry::store(
                entries,
                key,
                input,
                Metrics::default(),
                0
            ));
        };
        for _ in 0..25 {
            append(&mut entries);
        }
        let base = entries.used_bytes() - 25;
        let growth = allocation_counter::measure(|| {
            for _ in 25..4096 {
                append(&mut entries);
                assert_eq!(
                    entries.used_bytes(),
                    base + entries.get(key).unwrap().text.capacity()
                );
            }
        });
        assert!(growth.count_total <= 9, "{growth:?}");
    }

    #[test]
    fn template_hits_and_updates_preserve_recency_and_exclude_rtl() {
        let style = TextStyle::default();
        let input = |text| MeasureInput {
            text,
            style: style.resolved(14.),
            scale: 1.,
            font_rev: 0,
        };
        let rtl = TextStyle::default().with(|s| s.direction = TextDirection::Rtl);
        assert!(!MeasuredTemplates::eligible(MeasureInput {
            style: rtl.resolved(14.),
            ..input("ID 1")
        }));
        let mut templates = MeasuredTemplates::default();
        let size = MeasuredText {
            lines: 1,
            size: (20., 14.),
            first_line: None,
        };
        let width = AvailableSpace::Definite(40.);
        let mut metrics = Metrics::default();
        metrics.record(width, 1., size);
        for label in ["A1", "B1", "C1"] {
            templates.store(None, input(label), metrics);
        }
        templates.store(Some(2), input("A2"), metrics);
        assert_eq!(templates.find(input("C2")), Some(1));
        templates.get(2, width, &mut Metrics::default()).unwrap();
        assert_eq!(templates.find(input("B2")), Some(0));
        assert_eq!(templates.find(input("A2")), Some(1));
    }

    #[test]
    fn shared_metrics_fill_only_missing_intrinsic_probes() {
        let probe = |width| {
            Some(MeasuredText {
                lines: 1,
                size: (width, 16.),
                first_line: None,
            })
        };
        for existing in 0..2 {
            let mut local = Metrics::default();
            local.intrinsic[existing] = probe(32.);
            local.merge(Metrics {
                intrinsic: [probe(16.), probe(64.)],
                ..Default::default()
            });
            assert_eq!(local.intrinsic[existing].unwrap().size.0, 32.);
            assert_eq!(
                local.intrinsic[1 - existing].unwrap().size.0,
                [64., 16.][existing]
            );
        }
    }

    #[test]
    fn width_sweeps_match_fresh_parley_breaks_and_positions() {
        use crate::text::{OverflowWrap, WordBreak};
        for (font, size) in [(font_test_data::AHEM, 10.), (ttf_noto_sans::REGULAR, 18.)] {
            let mut actual = TextLayoutCache::new();
            actual.register_font_bytes(font);
            let mut tree = UiTree::new();
            let basic = "abc def ghi jkl";
            let with = |edit: fn(&mut TextStyle)| TextStyle::default().with(edit);
            for (label, style) in [
                (basic, TextStyle::default()),
                ("abc", TextStyle::default()),
                ("AVATAR Vivid WA Te AV field", TextStyle::default()),
                ("abc אבג def ghi jkl", TextStyle::default()),
                ("一二三四五六七八九十", TextStyle::default()),
                (
                    "a   b c  d   ",
                    with(|s| s.white_space = WhiteSpace::PreWrap),
                ),
                ("a b\nc d", with(|s| s.white_space = WhiteSpace::PreWrap)),
                ("abc\u{ad}def ghi", TextStyle::default()),
                (basic, with(|s| s.alignment = Alignment::Center)),
                (basic, with(|s| s.alignment = Alignment::End)),
                (basic, with(|s| s.text_overflow = TextOverflow::Ellipsis)),
                (basic, with(|s| s.word_break = WordBreak::BreakAll)),
                (basic, with(|s| s.overflow_wrap = OverflowWrap::Anywhere)),
                ("مرحبا بالعالم", with(|s| s.direction = TextDirection::Rtl)),
            ] {
                let basic_wrap = label == basic && style == TextStyle::default();
                // Underline requires positioned runs, bypassing the compact ASCII counter path.
                let style =
                    style.with(|s| s.decoration.line = crate::text::TextDecorationLine::UNDERLINE);
                let style = style.resolved(size);
                let key = (
                    tree.id(),
                    tree.spawn(NodeKind::Text(label.into()), NodeStyle::default()),
                );
                let mut fresh = CachedTextLayout::default();
                actual.shaper.prepare(
                    key,
                    &mut fresh,
                    label.into(),
                    (style, 1.),
                    (
                        TextPresentation::default(),
                        PrepareUse {
                            measurement: None,
                            shared: false,
                            numeric_width: None,
                        },
                    ),
                    || None,
                );
                // Force a real width-specific Parley break even above the canonical width.
                fresh.canonical_width = None;
                let mut last = 0;
                let mut reflows = 0;
                let snapshot = |layout: &super::super::TextLayout| {
                    (
                        layout.width().to_bits(),
                        layout.full_width().to_bits(),
                        layout.height().to_bits(),
                        layout
                            .lines()
                            .map(|l| {
                                (
                                    l.text_range(),
                                    l.metrics().advance.to_bits(),
                                    l.metrics().offset.to_bits(),
                                    l.metrics().baseline.to_bits(),
                                )
                            })
                            .collect::<Vec<_>>(),
                    )
                };
                let sweep = (160..=340).map(|step| step as f32 / 2.);
                for width in sweep
                    .clone()
                    .chain(sweep.rev())
                    .chain([109.998, 109.999, 110., 149.998, 149.999, 150.])
                {
                    let available = AvailableSpace::Definite(width);
                    let expected = actual.shaper.measure(&mut fresh, available);
                    let measured = actual.measure_intrinsic(key, label, style, available, 1.);
                    assert_eq!(
                        [measured.0.to_bits(), measured.1.to_bits()],
                        [expected.size.0.to_bits(), expected.size.1.to_bits()],
                        "{label} {width} {style:?}"
                    );
                    actual.shape_glyph_runs(key, label, style, Some(width), 1.);
                    let entry = actual.entries.get(key).unwrap();
                    assert_eq!(
                        snapshot(&entry.layout),
                        snapshot(&fresh.layout),
                        "{label} {width} {style:?}"
                    );
                    reflows += usize::from(entry.run_revision != last);
                    last = entry.run_revision;
                }
                if basic_wrap {
                    assert!(reflows < 15, "{reflows} reflows over 368 widths");
                }
            }
        }
    }

    #[test]
    fn compact_metrics_match_direct_parley_at_intrinsic_and_wrapping_widths() {
        let mut actual = cache(8 * 1024 * 1024);
        let mut parley = cache(0);
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default());
        let key = (tree.id(), id);
        let with = |edit: fn(&mut TextStyle)| TextStyle::default().with(edit);
        let cases = [
            (LABEL, TextStyle::default()),
            (
                LABEL,
                with(|style| style.text_box_trim = TextBoxTrim::CapBaseline),
            ),
            (LABEL, with(|style| style.letter_spacing = -10.0)),
            (LABEL, with(|style| style.alignment = Alignment::Center)),
            (LABEL, with(|style| style.alignment = Alignment::End)),
            (
                LABEL,
                with(|style| style.text_overflow = TextOverflow::Ellipsis),
            ),
            (
                "البداية 12 النهاية",
                with(|style| style.direction = TextDirection::Rtl),
            ),
            (
                "البداية 12 النهاية",
                with(|style| {
                    style.direction = TextDirection::Rtl;
                    style.wrap = false;
                }),
            ),
            (
                "a line with trailing spaces   ",
                with(|style| style.white_space = WhiteSpace::PreWrap),
            ),
            (
                "a hard break\nends the line",
                with(|style| style.wrap = false),
            ),
            (
                "a soft hy\u{ad}phen can change the wrap",
                TextStyle::default(),
            ),
        ];
        for (text, style) in cases {
            for scale in [1.0, 1.25, 2.0] {
                let mut variations = Default::default();
                let (style, _) = style.resolved(15.0).normalized(scale, &mut variations);
                let mut entry = CachedTextLayout::default();
                parley.shaper.prepare(
                    key,
                    &mut entry,
                    text.into(),
                    (style, scale),
                    (
                        TextPresentation::default(),
                        PrepareUse {
                            measurement: None,
                            shared: false,
                            numeric_width: None,
                        },
                    ),
                    || None,
                );
                let full = parley.shaper.probe(&mut entry, None).0.full_width() / scale;
                let widths = [
                    AvailableSpace::MinContent,
                    AvailableSpace::MaxContent,
                    AvailableSpace::Definite(full + 128.0),
                    AvailableSpace::Definite(full),
                    AvailableSpace::Definite(full * 0.99),
                    AvailableSpace::Definite(full * 0.30),
                    AvailableSpace::Definite(0.0),
                    AvailableSpace::Definite(full + 32.0),
                ];
                for width in widths.into_iter().cycle().take(2 * widths.len()) {
                    let expected = parley.shaper.measure(&mut entry, width);
                    let (size, first_line) = actual.measure_leaf(
                        key,
                        text.into(),
                        style,
                        (width, scale),
                        (TextPresentation::default(), None, false, false),
                    );
                    let context = (text, style.alignment, style.direction, width, scale);
                    assert_eq!(size, expected.size, "{context:?}");
                    let line = |line: crate::text::FirstLine| {
                        [line.baseline, line.block.height, line.block.top_trim]
                    };
                    assert_eq!(
                        first_line.map(line),
                        expected.first_line.map(line),
                        "{context:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn alternating_measure_and_paint_swap_shared_breaks_without_allocating() {
        let ahem = || {
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(font_test_data::AHEM);
            cache
        };
        let mut tree = UiTree::new();
        let label = "abc def ghi jkl ".repeat(10);
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default()),
        );
        let style = TextStyle::default().with(|s| {
            s.font_family = "Ahem".into();
            s.alignment = Alignment::Start;
            s.white_space = WhiteSpace::Normal;
        });
        let style = style.resolved(10.);
        let widths = [95., 45.];
        let expected = widths.map(|width| {
            let mut cold = ahem();
            let glyphs = cold
                .shape_glyph_runs(key, &label, style, Some(width), 1.)
                .to_vec();
            let size = cold.measure_intrinsic(
                key,
                label.as_str(),
                style,
                AvailableSpace::Definite(width),
                1.,
            );
            (size, glyphs)
        });
        assert_ne!(expected[0].0, expected[1].0);
        let mut cache = ahem();
        let frame = |cache: &mut TextLayoutCache, i: usize| {
            let width = widths[i];
            assert_eq!(
                cache.measure_intrinsic(
                    key,
                    label.as_str(),
                    style,
                    AvailableSpace::Definite(width),
                    1.
                ),
                expected[i].0
            );
            assert_eq!(
                cache.shape_glyph_runs(key, &label, style, Some(width), 1.),
                expected[i].1
            );
            Arc::as_ptr(&cache.entries.get(key).unwrap().layout)
        };
        let layouts = [0, 1].map(|i| frame(&mut cache, i));
        assert_ne!(layouts[0], layouts[1]);
        let warm = allocation_counter::measure(|| {
            for _ in 0..8 {
                for i in [0, 1] {
                    assert_eq!(frame(&mut cache, i), layouts[i]);
                    let spare = cache.entries.get(key).unwrap().probe.as_ref().unwrap();
                    assert_eq!(Arc::as_ptr(&spare.layout), layouts[1 - i]);
                }
            }
        });
        assert_eq!((warm.count_total, warm.bytes_total), (0, 0));
    }

    #[test]
    fn wrapping_probes_reuse_both_layouts_during_resize() {
        let mut cache = cache(8 * 1024 * 1024);
        let mut tree = UiTree::new();
        let label = LABEL.repeat(8);
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default()),
        );
        let style = TextStyle::default().with(|s| {
            s.alignment = Alignment::Center;
            s.direction = TextDirection::Rtl;
        });
        let style = style.resolved(14.);
        let frame = |cache: &mut TextLayoutCache, width| {
            cache.measure_intrinsic(
                key,
                label.as_str(),
                style,
                AvailableSpace::Definite(width),
                1.,
            );
            cache.shape_glyph_runs(key, label.as_str(), style, Some(width), 1.);
        };
        cache.shape_glyph_runs(key, label.as_str(), style, Some(440.), 1.);
        let count = cache.shape_count();
        frame(&mut cache, 130.);
        frame(&mut cache, 440.);
        let allocations = allocation_counter::measure(|| {
            for _ in 0..16 {
                frame(&mut cache, 130.);
                frame(&mut cache, 440.);
            }
        });
        assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));

        // New breaks may allocate Parley breaker scratch. The underlying two
        // LayoutData allocations must simply trade places on every frame.
        let layouts = |cache: &TextLayoutCache| {
            let entry = cache.entries.get(key).unwrap();
            [
                Arc::as_ptr(&entry.layout),
                Arc::as_ptr(&entry.probe.as_ref().unwrap().layout),
            ]
        };
        for width in (140..420).step_by(7) {
            let [current, spare] = layouts(&cache);
            frame(&mut cache, width as f32);
            assert_eq!(layouts(&cache), [spare, current]);
        }
        assert_eq!(cache.shape_count(), count);
    }

    #[test]
    fn offscreen_measurement_reclaims_spare_before_visible_paragraphs() {
        let mut cache = cache(8 * 1024 * 1024);
        let mut tree = UiTree::new();
        let [a, b, offscreen] = [(); 3].map(|_| {
            (
                tree.id(),
                tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default()),
            )
        });
        let first = LABEL.repeat(5);
        let second = LABEL.repeat(8);
        let style = TextStyle::default().with(|s| s.alignment = Alignment::Center);
        let style = style.resolved(14.);
        let paint = |cache: &mut TextLayoutCache| {
            for (key, label) in [(a, &first), (b, &second)] {
                cache.shape_glyph_runs(key, label, style, Some(440.), 1.);
            }
        };
        paint(&mut cache);
        let primary_bytes = cache.entries.used_bytes();
        cache.measure_intrinsic(
            b,
            second.as_str(),
            style,
            AvailableSpace::Definite(130.),
            1.,
        );
        assert!(cache.entries.get(b).unwrap().probe.is_some());
        cache.shared_budget -= cache.entry_budget() - cache.entries.used_bytes();
        cache.sync_entry_budget();
        let budget = cache.entry_budget();
        cache.measure_intrinsic(
            offscreen,
            "offscreen",
            style,
            AvailableSpace::Definite(100.),
            1.,
        );
        assert!(cache.entry_budget() < budget);
        assert!(cache.entries.get(a).is_some());
        assert!(cache.entries.get(b).unwrap().probe.is_none());
        assert_eq!(cache.entries.used_bytes(), primary_bytes);
        assert!(primary_bytes <= cache.entry_budget());
        let count = cache.shape_count();
        paint(&mut cache);
        assert_eq!(cache.shape_count(), count);
    }

    #[test]
    fn probe_index_survives_removal_replacement_and_admission_pressure() {
        let mut cache = cache(8 * 1024 * 1024);
        let mut tree = UiTree::new();
        let [a, b, c] = [(); 3].map(|_| {
            (
                tree.id(),
                tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default()),
            )
        });
        let style = TextStyle::default().with(|s| s.alignment = Alignment::Center);
        let style = style.resolved(14.);
        // Distinct paragraphs force local probes instead of shared metric hits.
        for (key, repeats) in [(a, 6), (b, 7), (c, 8)] {
            let label = LABEL.repeat(repeats);
            cache.shape_glyph_runs(key, label.as_str(), style, Some(440.), 1.);
            cache.measure_intrinsic(
                key,
                label.as_str(),
                style,
                AvailableSpace::Definite(130.),
                1.,
            );
            assert!(cache.entries.get(key).unwrap().probe.is_some());
        }
        cache.entries.remove(a);
        // C moved into A's previous slot. Replacing its content must unlink it.
        cache.shape_glyph_runs(c, "changed", style, Some(440.), 1.);
        assert!(cache.entries.get(c).unwrap().probe.is_none());
        let before = cache.entries.used_bytes();
        cache.entries.set_budget(before);
        cache.shape_glyph_runs(a, "new", style, Some(440.), 1.);
        assert_eq!(cache.entries.len(), 3);
        assert!(cache.entries.get(b).unwrap().probe.is_none());
        assert!(cache.entries.used_bytes() < before);
        for key in [a, b, c] {
            cache.entries.remove(key);
        }
        assert_eq!(cache.entries.used_bytes(), 0);
    }

    #[test]
    fn painting_a_measured_paragraph_adopts_the_exact_probe() {
        let mut cache = cache(8 * 1024 * 1024);
        let mut tree = UiTree::new();
        let label = LABEL.repeat(8);
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default()),
        );
        let style = TextStyle::default();
        let style = style.resolved(14.);
        cache.shape_glyph_runs(key, label.as_str(), style, Some(440.), 1.);
        let count = cache.shape_count();
        cache.measure_intrinsic(
            key,
            label.as_str(),
            style,
            AvailableSpace::Definite(130.),
            1.,
        );
        let probe = Arc::clone(
            &cache
                .entries
                .get(key)
                .unwrap()
                .probe
                .as_ref()
                .unwrap()
                .layout,
        );
        cache.shape_glyph_runs(key, label.as_str(), style, Some(130.), 1.);
        assert!(Arc::ptr_eq(&probe, &cache.entries.get(key).unwrap().layout));
        assert_eq!(cache.shape_count(), count);
    }

    #[test]
    fn long_single_line_metrics_hit_without_heavy_residency_or_allocations() {
        let mut cache = cache(8 * 1024 * 1024);
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default());
        let key = (tree.id(), id);
        let style = TextStyle::default();
        let style = style.resolved(14.0);
        let wide = AvailableSpace::Definite(1_200.0);
        let size = cache.measure_intrinsic(key, LABEL, style, wide, 1.0);
        let entry = cache.measured.get(key).unwrap();
        assert!(LABEL.len() > 64);
        let Some((SingleLineFit::AtLeast(canonical), _)) = entry.metrics.single_line else {
            panic!("missing canonical width");
        };
        assert!(canonical > 0.0);
        assert!(cache.entries.get(key).is_none());

        let intrinsic = [AvailableSpace::MinContent, AvailableSpace::MaxContent].map(|width| {
            (
                width,
                cache.measure_intrinsic(key, LABEL, style, width, 1.0),
            )
        });
        let allocations = allocation_counter::measure(|| {
            for i in 0..128 {
                let width = AvailableSpace::Definite(canonical + i as f32);
                assert_eq!(cache.measure_intrinsic(key, LABEL, style, width, 1.0), size);
                for (width, expected) in intrinsic {
                    assert_eq!(
                        cache.measure_intrinsic(key, LABEL, style, width, 1.0),
                        expected
                    );
                }
            }
        });
        assert_eq!((allocations.bytes_total, allocations.count_total), (0, 0));
        assert!(cache.entries.get(key).is_none());
    }

    #[test]
    fn alternating_scales_reuse_the_unique_measured_style() {
        let mut tree = UiTree::new();
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default()),
        );
        let mut cached = cache(8 << 20);
        let mut oracle = cache(0);
        let style = TextStyle::default();
        let probe = |cache: &mut TextLayoutCache, scale| {
            cache.measure_intrinsic(
                key,
                LABEL,
                style.resolved(14.),
                AvailableSpace::Definite(130.),
                scale,
            )
        };
        let cases = [1., 1.25].map(|scale| {
            let expected = probe(&mut oracle, scale);
            assert_eq!(probe(&mut cached, scale), expected);
            (scale, expected)
        });
        let warm = allocation_counter::measure(|| {
            for _ in 0..64 {
                for (scale, expected) in cases {
                    assert_eq!(probe(&mut cached, scale), expected);
                }
            }
        });
        assert_eq!((warm.count_total, warm.bytes_total), (0, 0));
    }

    #[test]
    fn compact_metrics_verify_edits_style_scale_and_font_revision() {
        let mut actual = cache(8 * 1024 * 1024);
        let mut fresh = cache(0);
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default());
        let key = (tree.id(), id);
        let style = TextStyle::default();
        let large = TextStyle::default().with(|style| style.font_size = Length::Px(28.0));
        let width = AvailableSpace::Definite(640.0);
        let alternate = "edited text has different metrics";
        let scenarios = [
            (LABEL, style.resolved(14.0), 1.0),
            (alternate, style.resolved(14.0), 1.0),
            (alternate, large.resolved(28.0), 1.0),
            (alternate, large.resolved(28.0), 1.25),
        ];
        for (label, style, scale) in scenarios {
            tree.set_text_authoritative(id, label).unwrap();
            assert_eq!(
                actual.measure_intrinsic(key, label, style, width, scale),
                fresh.measure_intrinsic(key, label, style, width, scale),
            );
            assert!(actual.measured.get(key).is_some());
        }
        let before = actual.font_db_rev();
        for cache in [&mut actual, &mut fresh] {
            cache.font_collection_mut().clear();
            assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        }
        assert_ne!(actual.font_db_rev(), before);
        assert!(actual.measured.get(key).is_none());
        let (_, style, scale) = scenarios[1];
        assert_eq!(
            actual.measure_intrinsic(key, alternate, style, width, scale),
            fresh.measure_intrinsic(key, alternate, style, width, scale),
        );
        assert!(actual.measured.get(key).is_some());

        let rich = Arc::new(RichText {
            text: "\u{fffc} edited text has different metrics".into(),
            spans: Vec::new(),
            inline_boxes: vec![crate::text::InlineBox {
                id: 5,
                index: 0,
                width: 12.0,
                height: 20.0,
                baseline: None,
                vertical_align: Default::default(),
            }],
        });
        let content = TextContent::Rich(&rich);
        assert_eq!(
            actual.measure_intrinsic(key, content, style, width, scale),
            fresh.measure_intrinsic(key, content, style, width, scale),
        );
        assert!(actual.measured.get(key).is_none());

        actual.measure_intrinsic(key, alternate, style, width, scale);
        assert!(actual.measured.get(key).is_some());
        let editor = (
            TextPresentation::default(),
            Some("placeholder"),
            true,
            false,
        );
        let with_editor = |cache: &mut TextLayoutCache| {
            cache
                .measure_leaf(key, "".into(), style, (width, scale), editor)
                .0
        };
        assert_eq!(with_editor(&mut actual), with_editor(&mut fresh));
        assert!(actual.measured.get(key).is_none());
        actual.measure_intrinsic(key, alternate, style, width, scale);
        actual.clear();
        assert_eq!(actual.measured.len(), 0);
        assert!(actual.measure_scratch.is_none());
    }

    #[test]
    fn unique_wrapping_messages_reuse_widths_and_release_page_storage() {
        const BUDGET: usize = 8 * 1024 * 1024;
        let mut tree = UiTree::new();
        let page = tree.spawn(NodeKind::Box, NodeStyle::default());
        let rows = (0..3000)
            .map(|i| {
                let label = format!("Message {i}: {}", LABEL.repeat(5));
                let id = tree
                    .spawn_child(
                        page,
                        NodeKind::Text(label.as_str().into()),
                        NodeStyle::default(),
                    )
                    .unwrap();
                ((tree.id(), id), label)
            })
            .collect::<Vec<_>>();
        let mut cache = cache(BUDGET);
        cache.bind_tree(&tree, 1.);
        let style = TextStyle::default();
        let style = style.resolved(14.);
        let measure = |cache: &mut TextLayoutCache, width: f32| {
            let mut height = 0.;
            for (key, label) in &rows {
                height += cache
                    .measure_intrinsic(
                        *key,
                        label.as_str(),
                        style,
                        AvailableSpace::Definite(width),
                        1.,
                    )
                    .1;
            }
            height
        };
        let mut expected = [0.; 2];
        let cold = allocation_counter::measure(|| {
            expected[0] = measure(&mut cache, 440.);
            for (key, label) in &rows[..16] {
                cache.shape_glyph_runs(*key, label.as_str(), style, Some(440.), 1.);
            }
            expected[1] = measure(&mut cache, 185.);
        });
        // Include transient allocations, retained hash buckets and private Parley
        // buffers, which the cache's payload estimates cannot observe directly.
        assert!(cold.bytes_total < 32 * 1024 * 1024, "{cold:?}");
        assert!(expected[1] > expected[0]);
        assert_eq!(cache.measured.len(), rows.len());
        assert!(cache.measured.used_bytes() <= cache.measured.budget());
        assert!(cache.entries.used_bytes() <= cache.entry_budget());
        assert!(cold.bytes_current <= BUDGET as i64);
        let shapes = cache.shape_count();
        let warm = allocation_counter::measure(|| {
            assert_eq!(measure(&mut cache, 440.), expected[0]);
            assert_eq!(measure(&mut cache, 185.), expected[1]);
        });
        assert_eq!(cache.shape_count(), shapes);
        assert_eq!((warm.count_total, warm.bytes_total), (0, 0));
        assert!(tree.remove_subtree(page));
        let retired = allocation_counter::measure(|| cache.prune_removed(&tree));
        assert_eq!(cache.measured.used_bytes(), 0);
        assert_eq!(cache.entries.used_bytes(), 0);
        assert!(cold.bytes_current + retired.bytes_current < 2 * 1024 * 1024);
        cache.clear();
        assert!(cache.shaper.short_layouts.is_empty());
    }

    #[test]
    fn measured_entries_are_pruned_after_regular_and_lagged_removals() {
        let mut tree = UiTree::new();
        let mut cache = cache(8 * 1024 * 1024);
        cache.bind_tree(&tree, 1.0);
        let style = TextStyle::default();
        let [first, lagged, live] = [(); 3].map(|_| {
            let id = tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default());
            let key = (tree.id(), id);
            cache.measure_intrinsic(
                key,
                LABEL,
                style.resolved(14.0),
                AvailableSpace::MaxContent,
                1.0,
            );
            assert!(cache.measured.get(key).is_some());
            id
        });
        assert!(tree.remove_subtree(first));
        cache.prune_removed(&tree);
        assert!(cache.measured.get((tree.id(), first)).is_none());

        assert!(tree.remove_subtree(lagged));
        let mut cursor = tree.removal_cursor();
        for _ in 0..4_100 {
            let id = tree.spawn(NodeKind::Box, NodeStyle::default());
            assert!(tree.remove_subtree(id));
        }
        assert!(tree.drain_removals(&mut cursor).is_err());
        cache.prune_removed(&tree);
        assert!(cache.measured.get((tree.id(), lagged)).is_none());
        assert!(cache.measured.get((tree.id(), live)).is_some());
    }

    #[test]
    fn tiny_budgets_keep_transient_results_with_exact_metrics() {
        let mut tree = UiTree::new();
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text(LABEL.into()), NodeStyle::default()),
        );
        let style = TextStyle::default();
        let style = style.resolved(16.0);
        let mut reference = cache(8 * 1024 * 1024);
        for bytes in [0, 64, 4096] {
            let mut small = cache(bytes);
            for width in [
                AvailableSpace::MinContent,
                AvailableSpace::Definite(110.0),
                AvailableSpace::MaxContent,
            ] {
                assert_eq!(
                    small.measure_intrinsic(key, LABEL, style, width, 1.0),
                    reference.measure_intrinsic(key, LABEL, style, width, 1.0),
                );
            }
            assert_eq!(small.measured.len(), 0);
            assert!(small.measure_scratch.is_none());
        }
    }

    #[test]
    fn compact_hit_releases_stale_transient_and_rejected_entry_falls_back_to_main_lru() {
        let mut cache = cache(256 * 1024);
        let mut tree = UiTree::new();
        let short = tree.spawn(NodeKind::Text("short".into()), NodeStyle::default());
        let huge_text = "A".repeat(4_096);
        let huge = tree.spawn(
            NodeKind::Text(huge_text.as_str().into()),
            NodeStyle::default(),
        );
        let style = TextStyle::default();
        let resolved = style.resolved(16.0);

        // Warm compact entry for short label.
        cache.measure_intrinsic(
            (tree.id(), short),
            "short",
            resolved,
            AvailableSpace::Definite(200.0),
            1.0,
        );
        // Shape oversized label into main tier transient slot.
        let _ = cache.shape_glyph_runs((tree.id(), huge), huge_text.as_str(), resolved, None, 1.0);
        assert!(cache.entries.just_finished((tree.id(), huge)).is_some());
        // A compact hit must drop the expired transient layout.
        cache.measure_intrinsic(
            (tree.id(), short),
            "short",
            resolved,
            AvailableSpace::Definite(200.0),
            1.0,
        );
        assert!(cache.entries.just_finished((tree.id(), huge)).is_none());

        // A collapsed-whitespace text whose raw bytes exceed compact budget (32 KiB)
        // must fall back to the main shaped LRU instead of reshaping every probe.
        let normal = TextStyle::default().with(|s| s.white_space = WhiteSpace::Normal);
        let normal_resolved = normal.resolved(16.0);
        let mut padded = String::with_capacity(40_961);
        padded.push('A');
        padded.extend(std::iter::repeat_n(' ', 40_960));
        let padded_node = tree.spawn(NodeKind::Text(padded.as_str().into()), NodeStyle::default());
        let key = (tree.id(), padded_node);
        cache.track_reshapes(16);
        cache.measure_intrinsic(
            key,
            padded.as_str(),
            normal_resolved,
            AvailableSpace::Definite(1_024.0),
            1.0,
        );
        let first_reshapes = cache.drain_reshapes().0.count();
        assert_eq!(first_reshapes, 1);
        assert!(cache.measured.get(key).is_none());
        assert!(cache.entries.get(key).is_some());
        cache.measure_intrinsic(
            key,
            padded.as_str(),
            normal_resolved,
            AvailableSpace::Definite(1_024.0),
            1.0,
        );
        assert_eq!(cache.drain_reshapes().0.count(), 0);
    }

    #[test]
    fn wrapping_working_set_uses_full_shared_budget_when_measured_is_empty() {
        let cache = cache(8 * 1024 * 1024);
        assert_eq!(cache.entries.budget(), cache.shared_budget);
        assert!(cache.entries.budget() > 6 * 1024 * 1024);
    }

    #[test]
    fn compact_measured_text_above_clip_culls_without_promoting_to_display_lru() {
        use crate::{
            layout::{FlexDirection, LayoutPass, Overflow, ViewportMetrics},
            paint::{PaintCache, extract_draw_list},
        };
        use fret_render::{Color, DrawList};

        let mut tree = UiTree::new();
        let scroller = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.0);
                style.height = Length::Px(40.0);
                style.flex_direction = FlexDirection::Column;
                style.overflow_y = Overflow::Scroll;
            }),
        );
        let row = NodeStyle::default().with(|style| {
            style.width = Length::Px(120.0);
            style.height = Length::Px(40.0);
            style.flex_shrink = 0.0;
            style.text_color = Color::WHITE;
        });
        let first = tree
            .spawn_child(
                scroller,
                NodeKind::Text("Above viewport".into()),
                row.clone(),
            )
            .unwrap();
        let spacer = tree
            .spawn_child(
                scroller,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(120.0);
                    style.height = Length::Px(120.0);
                    style.flex_shrink = 0.0;
                }),
            )
            .unwrap();
        let visible = tree
            .spawn_child(scroller, NodeKind::Text("Visible".into()), row)
            .unwrap();
        let _ = spacer;
        let mut text = cache(8 * 1024 * 1024);
        tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 40.0])).with_text(&mut text, 1.0));
        assert!(text.measured.get((tree.id(), first)).is_some());
        assert!(text.entries.get((tree.id(), first)).is_none());

        assert!(tree.set_scroll_offset(scroller, [0.0, 160.0]));
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            scroller,
            &mut text,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        assert!(
            text.entries.get((tree.id(), first)).is_none(),
            "culled compact-measured label above the scroll clip must not promote to display LRU"
        );
        assert!(
            text.entries.get((tree.id(), visible)).is_some(),
            "visible label must still paint and promote"
        );
        assert!(!draw.glyphs().is_empty());
    }
}
