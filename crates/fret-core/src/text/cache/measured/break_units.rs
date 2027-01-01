//! Compact, measurement-only projection of a plain Parley shape.
use super::{MeasureInput, MeasuredText, SameLines};
use crate::text::cache::{
    self, AvailableSpace, FirstLine, LayoutKey, ResolvedTextStyle, TextContent, TextLayout,
    TextLayoutCache, TextPresentation,
};
use crate::text::{Alignment, OverflowWrap, TextBoxTrim, TextDirection, WhiteSpace};

// Each unit is a sequence of palette indices terminated by a soft or hard
// boundary. Retain the individual additions: summing word advances first would
// change both the residual at an exact fit and the reported width by ulps.
const END: u8 = 128;
const SPACE: u8 = 64;
const INDEX: u8 = 63;
const NEWLINE: u8 = 127;

pub(super) struct BreakUnits {
    advances: Box<[f32]>,
    codes: Box<[u8]>,
    line_height: f32,
    baseline: f32,
    preserve: bool,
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
    fn bytes(&self) -> usize {
        size_of::<Self>() + size_of_val(&*self.advances) + self.codes.len()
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
    fn extract(layout: &mut TextLayout, text: &str, preserve: bool) -> Option<Self> {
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
        })
    }

    fn measure(&self, width: f32, scale: f32) -> (MeasuredText, SameLines) {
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
impl TextLayoutCache {
    pub(crate) fn measure_layout_leaf(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        constraint: (AvailableSpace, f32),
        context: (TextPresentation, Option<&str>, bool, bool),
    ) -> ((f32, f32), Option<FirstLine>) {
        if context == (TextPresentation::default(), None, false, false)
            && let TextContent::Plain(text) = content
            // Short display strings already share their complete Parley shape.
            && text.len() > cache::MEASURE_SCRATCH_BUDGET / 256 && text.len() <= 4096
            && let AvailableSpace::Definite(width) = constraint.0
            && let Some(size) = self.measure_paragraph(key, text, style, width, constraint.1)
        {
            return (size.size, size.first_line);
        }
        self.measure_leaf(key, content, style, constraint, context)
    }

    fn measure_paragraph(
        &mut self,
        key: LayoutKey,
        text: &str,
        style: ResolvedTextStyle<'_>,
        width: f32,
        scale: f32,
    ) -> Option<MeasuredText> {
        if self.measured.budget() == 0
            || !width.is_finite()
            || width < 0.
            || self
                .trees
                .get(&key.0)
                .is_some_and(|tree| tree.isolates.contains_key(&key.1))
        {
            return None;
        }
        let mut variations = Default::default();
        let input = MeasureInput::new(
            text.into(),
            style,
            scale,
            self.font_db_rev(),
            &mut variations,
        )?;
        let physical = width * input.scale;
        if !physical.is_finite() {
            return None;
        }
        let available = AvailableSpace::Definite(width);
        if let Some(entry) = self.measured.get_mut(key).filter(|e| e.matches(input))
            && let Some(units) = &entry.units
        {
            let result = entry
                .metrics
                .get(available, input.scale)
                .unwrap_or_else(|| {
                    let (size, range) = units.measure(physical, input.scale);
                    entry.metrics.record_wrap(physical, size, Some(range));
                    size
                });
            self.entries.discard_transient();
            self.measured.touch(key);
            return Some(result);
        }
        if !BreakUnits::eligible(input) {
            return None;
        }
        // The node can have intrinsic metrics from a digit-equivalent template.
        // Such a hit does not imply the existence of a shape for these bytes.
        let previous = self.measured.get(key).filter(|e| e.matches(input));
        // Repeated labels share the ordinary exact-key metrics. A previous
        // rejected shape keeps the original Parley fallback on future misses.
        if previous.is_some_and(|e| e.metrics.definite.is_some())
            || self.shaper.short_layouts.peek(input, available).is_some()
        {
            return self.measure_plain(key, text.into(), style, available, scale);
        }
        let mut metrics = previous.map_or_else(Default::default, |e| e.metrics);
        let misses = previous.map_or(0, |e| e.changing_misses);
        let map = cache::display_map(text, input.style, &[], None);
        let display = map.as_deref().map_or(text, cache::DisplayMap::text);
        let mut layout = std::mem::take(&mut self.shaper.probe_layout);
        self.shaper.record_reshape(key);
        self.shaper.build(
            &mut layout,
            display,
            None,
            map.as_deref(),
            input.style,
            input.scale,
        );
        let units = BreakUnits::extract(
            &mut layout,
            display,
            input.style.white_space == WhiteSpace::PreWrap,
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
        if let Some(slot) = self
            .shaper
            .short_layouts
            .metrics_slot(text, input.style, input.scale)
            && let Some(line) = self.shaper.short_layouts.measure(slot, input, true)
        {
            line.metrics = metrics;
        }
        // Borrow from the display LRU. Only resident bytes are deducted
        // from it, and the page returns that space on removal.
        let cap = self.shared_budget / 4 * 3;
        if checked.is_some() && self.measured.budget() < cap {
            self.measured.set_budget(cap);
        }
        if super::MeasuredEntry::store(&mut self.measured, key, input, metrics, misses)
            && let Some((units, _)) = checked
            && let Some(entry) = self.measured.get(key)
        {
            let bytes = super::spilled_bytes(&entry.text) + units.bytes();
            if let Some(entry) = self.measured.resize_payload(key, bytes) {
                entry.units = Some(Box::new(units));
            }
        }
        self.sync_entry_budget();
        Some(result)
    }
}

fn first(line: FirstLine) -> [f32; 3] {
    [line.baseline, line.block.height, line.block.top_trim]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NodeKind, NodeStyle, UiTree,
        text::{TextStyle, WordBreak},
    };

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
                        .measure_paragraph(key, &text, style, width, scale)
                        .unwrap_or_else(|| {
                            cache
                                .measure_plain(key, text.as_str().into(), style, mode, scale)
                                .unwrap()
                        });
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
                    .measure_layout_leaf(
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
