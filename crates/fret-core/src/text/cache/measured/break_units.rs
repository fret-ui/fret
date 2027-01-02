//! Compact, measurement-only projection of a plain Parley shape.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

use super::{MeasureInput, MeasuredText, Metrics, SameLines};
use crate::text::cache::{self, FirstLine, LayoutKey, TextLayout, TextLayoutCache};
use crate::text::{Alignment, OverflowWrap, TextBoxTrim, TextDirection, WhiteSpace, WordBreak};

// Each unit is a sequence of palette indices terminated by a soft or hard
// boundary. Retain the individual additions: summing word advances first would
// change both the residual at an exact fit and the reported width by ulps.
const END: u8 = 128;
const SPACE: u8 = 64;
const INDEX: u8 = 63;
const NEWLINE: u8 = 127;

#[cfg(test)]
thread_local! {
    static EXTRACTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MEASURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(in crate::text::cache) struct BreakUnits {
    advances: Box<[f32]>,
    codes: Box<[u8]>,
    line_height: f32,
    baseline: f32,
    preserve: bool,
    // A hint only. Eviction can recycle the slot while this Arc is pinned.
    shared_slot: u16,
    // Either cache can evict first. Keep the shared charge until the last
    // handle disappears, even if a node outlives its exact-key slot.
    shared_charge: Option<Arc<AtomicUsize>>,
}

impl Drop for BreakUnits {
    fn drop(&mut self) {
        if let Some(bytes) = &self.shared_charge {
            bytes.fetch_sub(self.bytes(), Relaxed);
        }
    }
}

// Parley divides a ligature's advance among its graphemes for caret
// positioning. The breaker adds the unsplit glyph once. Reject any split
// by checking the atom start offsets again after taking every opportunity.
fn atom_advance(c: &cache::Cluster<'_, cache::Brush>) -> Option<f32> {
    if !c.is_ligature_start() {
        return Some(c.advance());
    }
    let mut glyphs = c.glyphs();
    let advance = glyphs.next()?.advance;
    glyphs.next().is_none().then_some(advance)
}

fn simple_character(c: char) -> bool {
    matches!(c, ' '..='~' | '\n' | '\t' | '、'..='〿' | 'ぁ'..='ヿ' | '一'..='鿿' | '！'..='～')
}

impl BreakUnits {
    pub(in crate::text::cache) fn bytes(&self) -> usize {
        2 * size_of::<usize>() + size_of::<Self>() + size_of_val(&*self.advances) + self.codes.len()
    }

    pub(in crate::text::cache) fn charge_shared(&mut self, bytes: &Arc<AtomicUsize>, slot: u16) {
        self.shared_slot = slot;
        debug_assert!(self.shared_charge.is_none());
        bytes.fetch_add(self.bytes(), Relaxed);
        self.shared_charge = Some(Arc::clone(bytes));
    }

    fn eligible(input: MeasureInput<'_>) -> bool {
        let style = input.style;
        style.wraps()
            && style.alignment == Alignment::Start
            && style.direction != TextDirection::Rtl
            && style.letter_spacing == 0.
            && style.word_spacing == 0.
            && style.overflow_wrap == OverflowWrap::Normal
            && style.max_lines.is_none()
            && !style.text_overflow.is_ellipsis()
            && matches!(style.text_box_trim, TextBoxTrim::Auto | TextBoxTrim::None)
            && input.text.chars().all(simple_character)
    }

    // Parley exposes taken breaks, not the engine's private boundary bits.
    // A zero-width pass enumerates the soft opportunities in logical order.
    // Verify every atom against the unbroken shape before trusting that map.
    fn extract(
        layout: &mut TextLayout,
        text: &str,
        preserve: bool,
        policy: WordBreak,
    ) -> Option<Self> {
        #[cfg(test)]
        EXTRACTS.set(EXTRACTS.get() + 1);
        if layout.is_rtl() || layout.inline_boxes().len() != 0 {
            return None;
        }
        layout.break_all_lines(None);
        let first = layout.get(0)?;
        let line_height = first.metrics().line_height;
        let baseline = first.metrics().baseline;
        let mut advances = smallvec::SmallVec::<[f32; 64]>::new();
        let mut codes = Vec::with_capacity(text.len());
        let mut cursor = 0;
        let mut starts = smallvec::SmallVec::<[u16; 384]>::new();
        for line in layout.lines() {
            let mut pen = 0.;
            for c in line.runs().flat_map(|r| r.clusters()) {
                let range = c.text_range();
                if c.is_rtl() || range.start != cursor {
                    return None;
                }
                // BreakAll may reshape inside a ligature at an intermediate
                // width even when the zero-width pass left it intact.
                if policy == WordBreak::BreakAll
                    && (c.is_ligature_start() || c.is_ligature_continuation())
                {
                    return None;
                }
                cursor = range.end;
                if c.is_ligature_continuation() {
                    continue;
                }
                starts.push(u16::try_from(range.start).ok()?);
                let token = text.get(range)?;
                if token.chars().count() != 1 {
                    return None;
                }
                if c.is_hard_line_break() {
                    codes.push(NEWLINE);
                    continue;
                }
                let a = atom_advance(&c)?;
                if !a.is_finite() || a <= 0. {
                    return None;
                }
                pen += a;
                let index = advances.iter().position(|&v| v == a).unwrap_or_else(|| {
                    advances.push(a);
                    advances.len() - 1
                });
                if index >= INDEX as usize {
                    return None;
                }
                codes.push(
                    index as u8
                        | if matches!(token, " " | "\t") {
                            SPACE
                        } else {
                            0
                        },
                );
            }
            if pen != line.metrics().advance || line.metrics().line_height != line_height {
                return None;
            }
        }
        if cursor != text.len() {
            return None;
        }
        layout.break_all_lines(Some(0.));
        let mut count = 0;
        for line in layout.lines() {
            if line.metrics().line_height != line_height {
                return None;
            }
            let mut pen = 0.;
            for c in line.runs().flat_map(|r| r.clusters()) {
                if c.is_ligature_continuation() {
                    continue;
                }
                if usize::from(*starts.get(count)?) != c.text_range().start {
                    return None;
                }
                let code = *codes.get(count)?;
                count += 1;
                if code == NEWLINE {
                    if !c.is_hard_line_break() {
                        return None;
                    }
                } else {
                    let a = atom_advance(&c)?;
                    if a != advances[(code & INDEX) as usize] {
                        return None;
                    }
                    pen += a;
                }
            }
            if pen != line.metrics().advance {
                return None;
            }
            if count > 0 {
                codes[count - 1] |= END;
            }
        }
        if count != codes.len() {
            return None;
        }
        Some(Self {
            advances: advances.into_vec().into_boxed_slice(),
            codes: codes.into_boxed_slice(),
            line_height,
            baseline,
            preserve,
            shared_charge: None,
            shared_slot: u16::MAX,
        })
    }

    pub(in crate::text::cache) fn measure(
        &self,
        width: f32,
        scale: f32,
    ) -> (MeasuredText, SameLines) {
        #[cfg(test)]
        MEASURES.set(MEASURES.get() + 1);
        let limit = if width > 0. {
            width + cache::LAYOUT_WIDTH_FLOAT_TOLERANCE
        } else {
            width
        };
        let mut lower = 0f32;
        let mut upper = f32::INFINITY;
        let mut widest = 0f32;
        let mut lines = 1;
        let mut pen = 0.;
        let mut trailing = 0.;
        let mut begin = 0;
        for (end, &last) in self.codes.iter().enumerate() {
            if last & END == 0 {
                continue;
            }
            let unit = &self.codes[begin..=end];
            begin = end + 1;
            let mut next = pen;
            let mut ink = 0.;
            for &code in unit {
                if code & !END == NEWLINE {
                    break;
                }
                next += self.advances[(code & INDEX) as usize];
                if code & SPACE == 0 {
                    ink = next;
                }
            }
            if pen != 0. && ink > limit {
                upper =
                    upper.min((ink.next_down() - cache::LAYOUT_WIDTH_FLOAT_TOLERANCE).next_down());
                widest = widest.max(pen - trailing);
                lines += 1;
                next = 0.;
                for &code in unit {
                    if code & !END != NEWLINE {
                        next += self.advances[(code & INDEX) as usize];
                    }
                }
            } else if pen != 0. {
                lower = lower.max(ink);
            }
            pen = next;
            trailing = 0.;
            for &code in unit.iter().rev() {
                if code & !END == NEWLINE {
                    continue;
                }
                if code & SPACE == 0 {
                    break;
                }
                trailing += self.advances[(code & INDEX) as usize];
            }
            let hard = last & !END == NEWLINE;
            if hard || begin == self.codes.len() {
                if self.preserve && trailing > 0. {
                    // Conditional hanging depends on the actual constraint.
                    let fitting = trailing - trailing.min(pen - limit).max(0.);
                    trailing -= fitting;
                    lower = width;
                    upper = width;
                }
                widest = widest.max(pen - trailing);
                if hard {
                    lines += 1;
                    pen = 0.;
                    trailing = 0.;
                }
            }
        }
        let height = (f64::from(self.line_height) * lines as f64) as f32 / scale;
        (
            MeasuredText {
                lines,
                size: (cache::logical_measure_width(widest, scale), height),
                first_line: Some(FirstLine {
                    baseline: self.baseline / scale,
                    block: cache::TextBlock {
                        height,
                        top_trim: 0.,
                    },
                }),
            },
            SameLines {
                widest: lower.min(width),
                max_same_width: upper.max(width),
                source_advances: false,
            },
        )
    }
}

impl Metrics {
    pub(in crate::text::cache) fn reflow(
        &mut self,
        units: &BreakUnits,
        physical: f32,
        scale: f32,
    ) -> MeasuredText {
        let (size, range) = units.measure(physical, scale);
        self.record_wrap(physical, size, Some(range));
        size
    }
}

impl super::MeasuredEntry {
    pub(in crate::text::cache) fn reflow(
        &mut self,
        physical: f32,
        shared: &mut cache::short::ShortLayouts,
        input: MeasureInput<'_>,
        width: cache::AvailableSpace,
    ) -> Option<MeasuredText> {
        // Never admit a key here. Cycling more unique paragraphs than slots
        // must not cause allocations or evict other paragraphs on resize.
        let line = shared.paragraph(input, self.units.as_ref().map(|u| (u.shared_slot, u)));
        if let Some(line) = line.as_deref() {
            if self.units.is_none() {
                self.units.clone_from(&line.units);
            }
            self.metrics.merge(line.metrics);
            if let Some(size) = self.metrics.get(width, input.scale) {
                return Some(size);
            }
        }
        let units = self.units.as_deref()?;
        let size = self.metrics.reflow(units, physical, input.scale);
        if let Some(line) = line {
            line.metrics = *self.metrics;
        }
        Some(size)
    }
}

impl TextLayoutCache {
    #[cfg(test)]
    pub(crate) fn break_counts() -> (usize, usize) {
        (EXTRACTS.get(), MEASURES.get())
    }

    #[cfg(test)]
    pub(crate) fn has_break_units(&self, key: LayoutKey) -> bool {
        self.measured
            .get(key)
            .is_some_and(|entry| entry.units.is_some())
    }

    pub(in crate::text::cache) fn measure_paragraph(
        &mut self,
        key: LayoutKey,
        input: MeasureInput<'_>,
        physical: f32,
        mut metrics: Metrics,
        misses: u8,
        home: Option<usize>,
    ) -> Option<MeasuredText> {
        if !BreakUnits::eligible(input) {
            return None;
        }
        let text = input.text;
        let map = cache::display_map(text, input.style, &[], None);
        let display = map.as_deref().map_or(text, cache::DisplayMap::text);
        let mut layout = std::mem::take(&mut self.shaper.probe_layout);
        if let Some((shape, _)) = home.and_then(|slot| {
            self.shaper
                .short_layouts
                .shape(slot, text, input.style, input.scale)
        }) {
            // A short label may have an unwrapped shape from MaxContent.
            // Extract from a scratch copy without disturbing visible glyphs.
            layout.clone_from(&shape.layout);
        } else {
            self.shaper.record_reshape(key);
            self.shaper.build(
                &mut layout,
                display,
                None,
                map.as_deref(),
                input.style,
                input.scale,
            );
        }
        let units = BreakUnits::extract(
            &mut layout,
            display,
            input.style.white_space == WhiteSpace::PreWrap,
            input.style.word_break,
        );
        cache::break_text_lines(&mut layout, Some(physical.to_bits()));
        let result = MeasuredText::new(&layout, layout.width(), layout.len(), None, None);
        self.shaper.probe_layout = layout;
        let checked = units.and_then(|units| {
            let (check, range) = units.measure(physical, input.scale);
            (check.size == result.size
                && check.lines == result.lines
                && check.first_line.map(first) == result.first_line.map(first))
            .then_some((units, range))
        });
        metrics.record_wrap(physical, result, checked.as_ref().map(|pair| pair.1));
        self.entries.discard_transient();
        let units = self.shaper.short_layouts.publish_paragraph(
            home,
            input,
            metrics,
            checked.map(|(units, _)| units),
        );
        self.store_paragraph(key, input, metrics, misses, units);
        self.sync_entry_budget();
        Some(result)
    }

    pub(in crate::text::cache) fn store_paragraph(
        &mut self,
        key: LayoutKey,
        input: MeasureInput<'_>,
        metrics: Metrics,
        misses: u8,
        units: Option<Arc<BreakUnits>>,
    ) {
        // Borrow from the display LRU. Only resident bytes are deducted
        // from it, and the page returns that space on removal.
        let cap = self.measured.paragraph_budget();
        if units.is_some() && self.measured.budget() < cap {
            self.measured.set_budget(cap);
        }
        if super::MeasuredEntry::store(&mut self.measured, key, input, metrics, misses)
            && let Some(units) = units
            && let Some(entry) = self.measured.get(key)
            && entry.units.is_none()
        {
            let bytes = super::spilled_bytes(&entry.text)
                + size_of::<Metrics>()
                + if units.shared_charge.is_some() {
                    0
                } else {
                    units.bytes()
                };
            if let Some(entry) = self.measured.resize_payload(key, bytes) {
                entry.units = Some(units);
                self.measured.projection_added();
            }
        }
    }
}

fn first(line: FirstLine) -> [f32; 3] {
    [line.baseline, line.block.height, line.block.top_trim]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, NodeStyle, UiTree, text::TextStyle};
    use cache::{AvailableSpace, TextPresentation};

    fn cache_with_font(budget: usize) -> TextLayoutCache {
        let mut cache = TextLayoutCache::with_budget(budget);
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        cache
    }

    #[test]
    fn paragraph_breaks_match_uncached_parley() {
        let mut cache = cache_with_font(8 << 20);
        let mut oracle = cache_with_font(0);
        let mut tree = UiTree::new();
        for (label, policy, eligible) in [
            (
                "The road winds through a quiet valley beside the river. ",
                WordBreak::Normal,
                true,
            ),
            ("一二三四五六七八九十", WordBreak::Normal, true),
            ("An office in a field of flowers. ", WordBreak::Normal, true),
            (
                "Quick    brown fox   jumps over   a slow dog.  ",
                WordBreak::Normal,
                true,
            ),
            (
                "One line ends here.\nAnother follows it.\n",
                WordBreak::Normal,
                true,
            ),
            ("abcdefghijklm nopqrstu ", WordBreak::BreakAll, true),
            ("AVATAR office field ", WordBreak::BreakAll, false),
            ("مرحبا بالعالم 123 ", WordBreak::Normal, false),
        ] {
            let text = label.repeat(1 + 160 / label.len());
            let id = tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default());
            let key = (tree.id(), id);
            let style = TextStyle::default().with(|s| s.word_break = policy);
            let style = style.resolved(14.);
            for scale in [1., 1.25] {
                for w in (0..=580).step_by(5).chain((0..=580).rev().step_by(7)) {
                    let width = w as f32;
                    let mode = AvailableSpace::Definite(width);
                    let actual = cache
                        .measure_plain_impl(key, text.as_str().into(), style, mode, scale, true)
                        .unwrap();
                    let expected = oracle.measure_presented(
                        key,
                        text.as_str().into(),
                        style,
                        (mode, scale),
                        TextPresentation::default(),
                        (false, false, false),
                    );
                    assert_eq!(
                        (actual.size, actual.lines, actual.first_line.map(first)),
                        (
                            expected.size,
                            expected.lines,
                            expected.first_line.map(first)
                        ),
                        "{label} at {width} scale {scale}"
                    );
                    if w == 0 {
                        assert_eq!(
                            cache.measured.get(key).is_some_and(|e| e.units.is_some()),
                            eligible,
                            "{label}"
                        );
                    }
                }
            }
        }
    }

    fn measure(
        cache: &mut TextLayoutCache,
        key: LayoutKey,
        text: &str,
        style: &TextStyle,
        width: AvailableSpace,
    ) -> MeasuredText {
        cache
            .measure_plain_impl(key, text.into(), style.resolved(14.), width, 1., true)
            .unwrap()
    }

    #[test]
    fn break_all_rejects_internal_ligature_boundaries() {
        let mut tree = UiTree::new();
        // The regular Noto Sans fixture has no liga feature.
        let with_ligatures = |budget| {
            let mut cache = TextLayoutCache::with_budget(budget);
            cache.register_font_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING);
            cache
        };
        let style = TextStyle::default().with(|s| {
            s.word_break = WordBreak::BreakAll;
            s.font_family = "Noto Serif".into();
        });
        for label in ["[fi", "ffi"] {
            let text = label.repeat(50);
            let id = tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default());
            let key = (tree.id(), id);
            let mut cache = with_ligatures(8 << 20);
            let mut layout = TextLayout::new();
            cache
                .shaper
                .build(&mut layout, &text, None, None, style.resolved(14.), 1.);
            layout.break_all_lines(None);
            let mut pen = 0.;
            let mut widths = vec![0., f32::INFINITY];
            for cluster in layout
                .lines()
                .flat_map(|l| l.runs())
                .flat_map(|r| r.clusters())
                .take(9)
            {
                if cluster.is_ligature_continuation() {
                    let split: f32 = pen - cache::LAYOUT_WIDTH_FLOAT_TOLERANCE;
                    widths.extend([split.next_down(), split, split.next_up(), pen]);
                }
                pen += cluster.advance();
            }
            assert!(widths.len() > 2, "missing ligature for {label}");
            assert!(BreakUnits::extract(&mut layout, &text, false, WordBreak::BreakAll).is_none());
            let mut oracle = with_ligatures(0);
            for width in widths {
                let mode = AvailableSpace::Definite(width);
                let actual = measure(&mut cache, key, &text, &style, mode);
                let expected = oracle.measure_presented(
                    key,
                    text.as_str().into(),
                    style.resolved(14.),
                    (mode, 1.),
                    TextPresentation::default(),
                    (false, false, false),
                );
                assert_eq!(
                    (actual.size, actual.lines, actual.first_line.map(first)),
                    (
                        expected.size,
                        expected.lines,
                        expected.first_line.map(first)
                    ),
                    "{label} at {width}"
                );
                assert!(!cache.has_break_units(key));
            }
        }
    }

    #[test]
    fn oversized_shared_style_cannot_pin_a_paragraph_loan() {
        let mut tree = UiTree::new();
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(5);
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default()),
        );
        let mut cache = cache_with_font(256 << 10);
        let base = cache.measured.budget();
        let cap = cache.measured.paragraph_budget();
        let family = |n| {
            TextStyle::default().with(|s| {
                s.font_family = "a".repeat(n).into();
                s.locale = Some("en-US-x-long-private-locale".into());
            })
        };
        // Calibrate against this platform's resident and Arc sizes.
        measure(
            &mut cache,
            key,
            &text,
            &family(128),
            AvailableSpace::MinContent,
        );
        let style = family(128 + cap - cache.measured.used_bytes() - 16);
        for mode in [
            AvailableSpace::Definite(120.),
            AvailableSpace::MinContent,
            AvailableSpace::MaxContent,
        ] {
            measure(&mut cache, key, &text, &style, mode);
            // The base metrics alone exceed the normal cap. A rejected
            // projection must release the loan and the oversized key.
            assert_eq!(cache.measured.budget(), base);
            assert_eq!(cache.measured.used_bytes(), 0);
            assert!(!cache.has_break_units(key));
        }
    }

    #[test]
    fn changing_long_counters_reuse_uniform_digit_metrics() {
        let mut tree = UiTree::new();
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text("".into()), NodeStyle::default()),
        );
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let style = TextStyle::default().with(|s| {
            s.font_family = "Ahem".into();
            s.word_break = WordBreak::BreakAll;
        });
        let labels = (0..128).map(|i| format!("{i:0130}")).collect::<Vec<_>>();
        let frame = |cache: &mut TextLayoutCache, label: &str| {
            measure(cache, key, label, &style, AvailableSpace::Definite(140.))
        };
        let initial = frame(&mut cache, &labels[0]);
        assert_eq!(initial.lines, 13);
        let count = cache.shape_count();
        let warm = allocation_counter::measure(|| {
            for label in &labels[1..] {
                assert_eq!(frame(&mut cache, label).size, initial.size);
            }
        });
        assert_eq!(cache.shape_count(), count);
        assert_eq!((warm.count_total, warm.bytes_total), (0, 0));
        for c in ['a', 'b', 'c', 'd'] {
            frame(&mut cache, &c.to_string().repeat(130));
        }
        assert!(cache.measured.get(key).unwrap().changing_misses >= cache::CHANGING_MISS_LIMIT);
        assert!(!cache.has_break_units(key));
    }

    #[test]
    fn break_units_follow_style_font_and_node_lifetimes() {
        let mut tree = UiTree::new();
        let page = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut cache = cache_with_font(8 << 20);
        let labels = ["one ".repeat(48), "two ".repeat(48)];
        let keys = labels.each_ref().map(|label| {
            (
                tree.id(),
                tree.spawn_child(
                    page,
                    NodeKind::Text(label.as_str().into()),
                    NodeStyle::default(),
                )
                .unwrap(),
            )
        });
        cache.bind_tree(&tree, 1.);
        let probe = |cache: &mut TextLayoutCache, i: usize, style: &TextStyle| {
            measure(
                cache,
                keys[i],
                &labels[i],
                style,
                AvailableSpace::Definite(120.),
            )
        };
        let style = TextStyle::default();
        probe(&mut cache, 0, &style);
        assert!(cache.has_break_units(keys[0]));
        probe(
            &mut cache,
            0,
            &TextStyle::default().with(|s| s.wrap = false),
        );
        assert!(!cache.has_break_units(keys[0]));
        probe(&mut cache, 1, &style);
        assert!(cache.has_break_units(keys[1]));
        let rev = cache.font_db_rev();
        cache.register_font_bytes(font_test_data::AHEM);
        assert!(cache.font_db_rev() > rev);
        assert_eq!(cache.measured.used_bytes(), 0);
        for (i, key) in keys.iter().enumerate() {
            probe(&mut cache, i, &style);
            assert!(cache.has_break_units(*key));
        }
        cache.measured.set_budget(cache.measured.used_bytes() - 1);
        assert!(!cache.has_break_units(keys[0]));
        assert!(cache.has_break_units(keys[1]));
        assert!(tree.remove_subtree(keys[1].1));
        cache.prune_removed(&tree);
        assert_eq!(cache.measured.used_bytes(), 0);
        probe(
            &mut cache,
            0,
            &TextStyle::default().with(|s| s.word_break = WordBreak::BreakAll),
        );
        assert!(cache.has_break_units(keys[0]));
        assert!(tree.remove_subtree(page));
        cache.prune_removed(&tree);
        assert_eq!(cache.measured.used_bytes(), 0);
        assert_eq!(cache.entries.budget(), cache.shared_budget);
    }

    #[test]
    fn shared_breaks_follow_the_last_owner_and_either_node_can_reflow_first() {
        let mut tree = UiTree::new();
        let label = "A long path winds through a quiet valley. ".repeat(5);
        let keys = [(); 2].map(|_| {
            (
                tree.id(),
                tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default()),
            )
        });
        let style = TextStyle::default();
        let probe = |cache: &mut TextLayoutCache, index: usize, width| {
            measure(
                cache,
                keys[index],
                &label,
                &style,
                AvailableSpace::Definite(width),
            )
            .size
        };
        for remove_node_first in [false, true] {
            let mut cache = cache_with_font(8 << 20);
            let before = TextLayoutCache::break_counts();
            assert_eq!(probe(&mut cache, 0, 110.), probe(&mut cache, 1, 110.));
            let units = cache.measured.get(keys[0]).unwrap().units.as_ref().unwrap();
            let bytes = units.bytes();
            let charge = Arc::clone(units.shared_charge.as_ref().unwrap());
            assert_eq!(charge.load(Relaxed), bytes);
            assert_eq!(Arc::strong_count(units), 3);
            let shapes = cache.shape_count();
            for (first, width) in [(1, 260.), (0, 530.), (1, 850.)] {
                let prior = TextLayoutCache::break_counts();
                let size = probe(&mut cache, first, width);
                assert_eq!(TextLayoutCache::break_counts().1, prior.1 + 1);
                assert_eq!(probe(&mut cache, 1 - first, width), size);
                assert_eq!(TextLayoutCache::break_counts(), (before.0 + 1, prior.1 + 1));
            }
            if remove_node_first {
                cache.measured.remove(keys[0]);
                assert_eq!(charge.load(Relaxed), bytes);
                probe(&mut cache, 1, 75.);
                cache.shaper.short_layouts.clear();
            } else {
                cache.shaper.short_layouts.clear();
                assert_eq!(charge.load(Relaxed), bytes);
                probe(&mut cache, 0, 75.);
                cache.measured.remove(keys[0]);
            }
            assert_eq!(charge.load(Relaxed), bytes);
            cache.measured.remove(keys[1]);
            assert_eq!(charge.load(Relaxed), 0);
            assert_eq!(cache.shape_count(), shapes);
        }
    }

    #[test]
    fn paragraph_budget_tracks_nodes_and_sparse_table_growth() {
        const BUDGET: usize = 8 << 20;
        let mut tree = UiTree::new();
        let labels: Vec<_> = (0..15_000)
            .map(|_| {
                (
                    tree.id(),
                    tree.spawn(NodeKind::Text("x".into()), NodeStyle::default()),
                )
            })
            .collect();
        let centered = TextStyle::default().with(|s| s.alignment = Alignment::Center);
        let body = "A short message with enough words to wrap when the window becomes narrow.";
        let style = TextStyle::default();
        for reset in ["remove", "clear", "font", "live"] {
            let key = (
                tree.id(),
                tree.spawn(NodeKind::Text(body.into()), NodeStyle::default()),
            );
            let mut cache = cache_with_font(BUDGET);
            cache.bind_tree(&tree, 1.);
            let base = cache.measured.budget();
            let initial = allocation_counter::measure(|| {
                measure(&mut cache, key, body, &style, AvailableSpace::MaxContent);
                measure(
                    &mut cache,
                    key,
                    body,
                    &style,
                    AvailableSpace::Definite(100.),
                );
                assert!(cache.has_break_units(key));
                assert!(cache.measured.budget() > base);
            });
            if reset == "remove" {
                assert!(tree.remove_subtree(key.1));
            }
            let released = allocation_counter::measure(|| match reset {
                "remove" => cache.prune_removed(&tree),
                "clear" => cache.clear(),
                "font" => cache.bump_font_revision(),
                _ => (),
            });
            if reset != "live" {
                assert_eq!(cache.measured.budget(), base);
            } else {
                // Force the growth edge even if the logical loan would stop
                // admissions first. Physical capacity must cap it independently.
                cache.measured.set_budget(cache.shared_budget / 4 * 3);
            }
            let mut live = initial.bytes_current + released.bytes_current;
            // Keep the paragraph recent without interrupting style sharing
            // between consecutive labels. It occupies one live bucket.
            for batch in [
                &labels[..14_335],
                &labels[14_335..14_336],
                &labels[14_336..14_337],
                &labels[14_337..],
            ] {
                live += allocation_counter::measure(|| {
                    if reset == "live" {
                        cache.measured.touch(key);
                    }
                    for &label in batch {
                        measure(
                            &mut cache,
                            label,
                            "x",
                            &centered,
                            AvailableSpace::Definite(100.),
                        );
                        assert!(cache.measured.resident_bytes() <= cache.shared_budget);
                    }
                })
                .bytes_current;
                if reset == "live" && batch.len() == 14_335 {
                    assert_eq!(cache.measured.len(), 14_336);
                }
                assert!(live <= BUDGET as i64, "{reset}: {live}");
            }
            println!("{reset}: {live} B, {} nodes", cache.measured.len());
        }
    }

    #[test]
    fn siblings_retain_breaks_after_originals_and_shared_slots_leave() {
        let mut tree = UiTree::new();
        let mut cache = cache_with_font(8 << 20);
        let style = TextStyle::default();
        let rows = (0..3000)
            .map(|i| {
                let mut text = "The quiet road winds past the lake. ".repeat(4);
                for divisor in [676, 26, 1] {
                    text.push(char::from(b'a' + ((i / divisor) % 26) as u8));
                }
                let keys = [(); 2].map(|_| {
                    (
                        tree.id(),
                        tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default()),
                    )
                });
                (keys, text)
            })
            .collect::<Vec<_>>();
        let before = TextLayoutCache::break_counts();
        for (i, (keys, text)) in rows.iter().enumerate() {
            let [a, b] = *keys;
            if i % 2 == 0 {
                measure(&mut cache, b, text, &style, AvailableSpace::MaxContent);
            }
            for key in [a, b] {
                measure(
                    &mut cache,
                    key,
                    text,
                    &style,
                    AvailableSpace::Definite(280.),
                );
            }
            let units = |key| {
                cache
                    .measured
                    .get(key)
                    .unwrap()
                    .units
                    .as_ref()
                    .unwrap_or_else(|| panic!("missing projection at {i} {key:?}"))
            };
            assert!(Arc::ptr_eq(units(a), units(b)));
        }
        assert_eq!(cache.measured.len(), 6000);
        assert_eq!(TextLayoutCache::break_counts().0 - before.0, rows.len());
        for ([a, _], _) in &rows {
            cache.measured.remove(*a);
        }
        // Rotate the clock twice so even recently touched keys must leave.
        let revision = cache.font_db_rev();
        let shared = &mut cache.shaper.short_layouts;
        for i in 0..4096 {
            let label = format!("other {i}");
            let mut variations = Default::default();
            let input = MeasureInput::new(
                label.as_str().into(),
                style.resolved(14.),
                1.,
                revision,
                &mut variations,
            )
            .unwrap();
            let home = shared
                .metrics_slot(input.text, input.style, input.scale)
                .unwrap();
            shared.measure(home, input, true).unwrap();
        }
        for ([_, b], _) in &rows {
            let units = cache.measured.get(*b).unwrap().units.as_ref().unwrap();
            assert_eq!(Arc::strong_count(units), 1);
        }
        let shapes = cache.shape_count();
        let warm = allocation_counter::measure(|| {
            for width in [120., 620., 240., 1600., 110.] {
                for ([_, b], text) in &rows {
                    let size = measure(
                        &mut cache,
                        *b,
                        text,
                        &style,
                        AvailableSpace::Definite(width),
                    );
                    assert_eq!(size.lines > 1, width < 1600.);
                }
            }
        });
        assert_eq!(cache.shape_count(), shapes);
        assert_eq!((warm.count_total, warm.bytes_total), (0, 0));
    }

    #[test]
    fn short_to_long_evictions_release_sparse_buckets() {
        const BUDGET: usize = 8 << 20;
        let mut tree = UiTree::new();
        let mut cache = cache_with_font(BUDGET);
        let style = TextStyle::default();
        let rows = (0..7700)
            .map(|i| {
                let len = if i < 7200 { 130 } else { 4096 };
                let label = format!("{i:04}{}", "a ".repeat((len - 4) / 2));
                let key = (
                    tree.id(),
                    tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default()),
                );
                (key, label)
            })
            .collect::<Vec<_>>();
        let sweep = |cache: &mut TextLayoutCache, range: std::ops::Range<usize>| {
            allocation_counter::measure(|| {
                for (key, text) in &rows[range] {
                    measure(cache, *key, text, &style, AvailableSpace::Definite(200.));
                    assert!(cache.has_break_units(*key));
                }
            })
        };
        let short = sweep(&mut cache, 0..7200);
        let high = cache.measured.len();
        println!(
            "{high} short entries, used={}, resident={}",
            cache.measured.used_bytes(),
            cache.measured.resident_bytes()
        );
        assert_eq!(high, 7200);
        assert!(short.bytes_current <= BUDGET as i64, "{short:?}");
        let long = sweep(&mut cache, 7200..7700);
        println!(
            "short={} B, after long={} B",
            short.bytes_current,
            short.bytes_current + long.bytes_current
        );
        println!(
            "{} after long, used={}, resident={}",
            cache.measured.len(),
            cache.measured.used_bytes(),
            cache.measured.resident_bytes()
        );
        assert!(cache.measured.len() < high / 4);
        assert!(
            short.bytes_current + long.bytes_current <= BUDGET as i64,
            "{short:?} {long:?}"
        );
    }

    #[test]
    fn paragraph_sweep_keeps_three_thousand_unique_shapes_compact() {
        const BUDGET: usize = 8 << 20;
        let mut tree = UiTree::new();
        let mut cache = cache_with_font(BUDGET);
        let style = TextStyle::default();
        let style = style.resolved(14.);
        let rows = (0..3000)
            .map(|i| {
                let text = format!(
                    "Message {i}: {}",
                    "The road winds through a quiet valley beside the river. ".repeat(3 + i % 4)
                );
                let id = tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default());
                ((tree.id(), id), text)
            })
            .collect::<Vec<_>>();
        let sweep = |cache: &mut TextLayoutCache, width| {
            let mut height = 0.;
            for (key, text) in &rows {
                height += cache
                    .measure_leaf(
                        *key,
                        text.as_str().into(),
                        style,
                        (AvailableSpace::Definite(width), 1.),
                        (TextPresentation::default(), None, false, false),
                    )
                    .0
                    .1;
            }
            height
        };
        let mut start = 0.;
        let cold = allocation_counter::measure(|| start = sweep(&mut cache, 640.));
        let count = cache.shape_count();
        let bytes = rows
            .iter()
            .map(|(key, _)| {
                cache
                    .measured
                    .get(*key)
                    .unwrap()
                    .units
                    .as_ref()
                    .unwrap()
                    .bytes()
            })
            .sum::<usize>();
        assert!(cold.bytes_current <= BUDGET as i64);
        assert!(cache.measured.used_bytes() <= cache.measured.budget());
        assert_eq!(cache.entries.len(), 0);
        assert_eq!(count, rows.len() as u64);
        let mut end = 0.;
        let warm = allocation_counter::measure(|| {
            for step in 1..=20 {
                end = sweep(&mut cache, 640. + 28. * step as f32);
            }
        });
        println!(
            "shape_count={count}, units={bytes}, measured={}, live={}, warm={warm:?}",
            cache.measured.used_bytes(),
            cold.bytes_current
        );
        assert!(start > end);
        assert_eq!(count, cache.shape_count());
        assert_eq!((warm.bytes_total, warm.count_total), (0, 0));
    }
}
