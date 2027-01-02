use std::{
    hash::{Hash, Hasher},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

use rustc_hash::FxHasher;

use super::measured::{BreakUnits, Metrics};
use super::{Length, ResolvedTextStyle, TextLayout, TextStyle, hash_resolved_style, layout_bytes};

const MAX_SLOTS: usize = 2048;
const EMPTY: u16 = u16::MAX;
const MAX_KEY_BYTES: usize = 4 * 1024;
const SLOT_BYTES: usize = size_of::<Option<SharedLine>>() + size_of::<u16>();
const MAX_SLOT_BYTES: usize = 96 * 1024;
const UNIT_COUNTER_BYTES: usize = 2 * size_of::<usize>() + size_of::<AtomicUsize>();

pub(super) struct SharedShape {
    pub(super) layout: Arc<TextLayout>,
    // Parley keeps private buffers when rebuilding a shorter display string.
    pub(super) layout_bytes: usize,
    touched: bool,
    measurement_only: bool,
    pub(super) range: Option<super::measured::SameLines>,
    pub(super) width: super::WidthKey,
    // Only displayed paragraphs need alternate line breaks. Keep this sparse
    // and charge its storage to the same evictable shape as the primary.
    breaks: Option<Box<DisplayBreaks>>,
}

#[derive(Default)]
struct DisplayBreaks {
    previous: [Option<super::ProbeLayout>; 4],
    bytes: usize,
}

impl SharedShape {
    fn probe(&self, target: super::WidthKey) -> Option<super::ProbeLayout> {
        let (layout, same_lines) = if target == self.width {
            (&self.layout, self.range)
        } else {
            let saved = self
                .breaks
                .as_ref()?
                .previous
                .iter()
                .flatten()
                .find(|p| p.width == target)?;
            (&saved.layout, saved.same_lines)
        };
        Some(super::ProbeLayout {
            layout: Arc::clone(layout),
            width: target,
            cap_trim: None,
            same_lines,
        })
    }

    // Remember only previously displayed breaks. Rotate the oldest alternate
    // in place, so a new working set can replace the initial resize widths.
    fn remember(
        &mut self,
        entry: &super::CachedTextLayout,
        width: super::WidthKey,
        free: usize,
    ) -> usize {
        if width == self.width
            || self
                .breaks
                .as_ref()
                .is_some_and(|b| b.previous.iter().flatten().any(|p| p.width == width))
        {
            return 0;
        }
        let metadata = if self.breaks.is_none() {
            size_of::<DisplayBreaks>()
        } else {
            0
        };
        let full = self
            .breaks
            .as_ref()
            .is_some_and(|b| b.previous.last().is_some_and(Option::is_some));
        let extra = if full {
            0
        } else {
            metadata + self.layout_bytes
        };
        if extra > free {
            return 0;
        }
        let history = self.breaks.get_or_insert_with(Default::default);
        history.previous.rotate_right(1);
        history.previous[0] = Some(super::ProbeLayout {
            layout: Arc::clone(&entry.layout),
            width,
            cap_trim: None,
            same_lines: entry.same_lines,
        });
        history.bytes += extra - metadata;
        extra
    }

    fn charge(&self) -> usize {
        self.layout_bytes
            + self
                .breaks
                .as_ref()
                .map_or(0, |b| b.bytes + size_of::<DisplayBreaks>())
    }
}

pub(super) struct SharedLine {
    pub(super) units: Option<Arc<BreakUnits>>,
    pub(super) shape: Option<SharedShape>,
    pub(super) metrics: Metrics,
    scale: f32,
    pub(super) canonical: Option<f32>,
    bucket: u16,
    next: u16,
    text: Box<str>,
    style: TextStyle,
    bytes: usize,
    touched: bool,
}

/// Independent clocks over a single exact-key arena. Glyph eviction leaves
/// the much cheaper measurements intact. Hash chains share the entire slot
/// arena, so colliding labels can coexist even at high occupancy. The font
/// revision scopes the table: TextShaper clears it on every font change.
/// Small budgets prioritize the node LRU until a shared slot can hold a useful shaped label.
pub(super) struct ShortLayouts {
    slots: Vec<Option<SharedLine>>,
    slot_count: usize,
    total_budget: usize,
    used_bytes: usize,
    hand: usize,
    shape_hand: usize,
    shape_bytes: usize,
    measurement_bytes: usize,
    unit_bytes: Option<Arc<AtomicUsize>>,
    heads: Vec<u16>,
}

impl ShortLayouts {
    pub(super) fn new(budget: usize) -> Self {
        // Allow a useful first shape even in small caches. Additional slots
        // can hold just a key and metrics, with no Parley storage at all.
        let minimum = if budget < 1024 * 1024 {
            minimum_slot_bytes()
        } else {
            SLOT_BYTES + layout_bytes(&TextLayout::new()) + 256
        };
        let mut slot_count = MAX_SLOTS;
        while slot_count > 0 && budget / slot_count <= minimum {
            slot_count >>= 1;
        }
        Self {
            slots: Vec::new(),
            slot_count,
            total_budget: if slot_count == 0 { 0 } else { budget },
            used_bytes: 0,
            hand: 0,
            shape_hand: 0,
            shape_bytes: 0,
            measurement_bytes: 0,
            unit_bytes: None,
            heads: Vec::new(),
        }
    }

    pub(super) fn budget(&self) -> usize {
        self.total_budget
    }

    fn payload_budget(&self) -> usize {
        self.total_budget
            - self.slot_count * SLOT_BYTES
            - self
                .unit_bytes
                .as_ref()
                .map_or(0, |bytes| UNIT_COUNTER_BYTES + bytes.load(Relaxed))
    }

    fn entry_limit(&self) -> usize {
        self.payload_budget()
            .min(MAX_SLOT_BYTES - size_of::<Option<SharedLine>>())
    }

    pub(super) fn clear(&mut self) {
        self.slots.clear();
        self.heads.clear();
        self.used_bytes = 0;
        self.hand = 0;
        self.shape_hand = 0;
        self.shape_bytes = 0;
        self.measurement_bytes = 0;
    }

    pub(super) fn slot(
        &self,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<usize> {
        self.metrics_slot(text, style, scale).filter(|&home| {
            text.len() * 256 <= self.entry_limit()
                || self.index(home, text, style, scale).is_some_and(|i| {
                    self.slots[i]
                        .as_ref()
                        .is_some_and(|line| line.shape.is_some())
                })
        })
    }

    pub(super) fn metrics_slot(
        &self,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<usize> {
        if self.slot_count == 0
            || text.is_empty()
            || text.len() > MAX_KEY_BYTES
            || style.font_family.len() > MAX_KEY_BYTES
            || style
                .locale
                .is_some_and(|locale| locale.len() > MAX_KEY_BYTES)
            || style.font_features.spilled()
            || style.font_variations.spilled()
            || key_bytes(text, style) > self.entry_limit()
        {
            return None;
        }
        // The full resolved style and the original bytes are compared on every hit.
        let mut hash = FxHasher::default();
        hash_resolved_style(style, scale, &mut hash);
        text.hash(&mut hash);
        Some(hash.finish() as usize & (self.slot_count - 1))
    }

    fn index(
        &self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<usize> {
        let mut cursor = *self.heads.get(home)?;
        while cursor != EMPTY {
            let line = self.slots[usize::from(cursor)].as_ref()?;
            if line.text.as_ref() == text
                && line.scale == scale
                && line.style.font_size == Length::Px(style.font_size)
                && line.style.resolved(style.font_size) == style
            {
                return Some(usize::from(cursor));
            }
            cursor = line.next;
        }
        None
    }
    pub(super) fn peek(
        &self,
        input: super::MeasureInput<'_>,
        width: super::AvailableSpace,
    ) -> Option<super::MeasuredText> {
        let home = self.metrics_slot(input.text, input.style, input.scale)?;
        let index = self.index(home, input.text, input.style, input.scale)?;
        self.slots[index].as_ref()?.metrics.get(width, input.scale)
    }

    pub(super) fn find(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<&mut SharedLine> {
        let i = self.index(home, text, style, scale)?;
        let line = self.slots[i].as_mut()?;
        line.touched = true;
        Some(line)
    }

    pub(super) fn paragraph(
        &mut self,
        input: super::MeasureInput<'_>,
        hint: Option<(u16, &Arc<BreakUnits>)>,
    ) -> Option<&mut SharedLine> {
        // The caller already matched the node's text, style, scale and fonts.
        // An identical projection pins the original exact-key association.
        if let Some((slot, units)) = hint
            && let Some(Some(line)) = self.slots.get(usize::from(slot))
            && line.units.as_ref().is_some_and(|u| Arc::ptr_eq(u, units))
        {
            let line = self.slots[usize::from(slot)].as_mut()?;
            line.touched = true;
            return Some(line);
        }
        let home = self.metrics_slot(input.text, input.style, input.scale)?;
        self.find(home, input.text, input.style, input.scale)
    }

    pub(super) fn shape(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<(&SharedShape, Option<f32>)> {
        let line = self.find(home, text, style, scale)?;
        let shape = line.shape.as_mut()?;
        shape.touched = true;
        Some((shape, line.canonical))
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    #[cfg(test)]
    fn get(
        &mut self,
        slot: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<Arc<TextLayout>> {
        Some(Arc::clone(&self.shape(slot, text, style, scale)?.0.layout))
    }

    pub(super) fn insert(
        &mut self,
        slot: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        layout: &Arc<TextLayout>,
        bytes: usize,
    ) {
        debug_assert!(bytes >= layout_bytes(layout));
        let key = key_bytes(text, style);
        if slot >= self.slot_count || bytes.saturating_add(key) > self.entry_limit() {
            return;
        }
        let scale = layout.scale();
        let existing = self.index(slot, text, style, scale);
        let remaining = self.payload_budget() - bytes;
        // Preflight both the key and shape before either clock can evict a
        // resident. A glyph eviction cannot reclaim bytes owned by keys.
        let new_key = if existing.is_some() { 0 } else { key };
        if self.used_bytes - self.shape_bytes + new_key > remaining {
            return;
        }
        let i = existing.unwrap_or_else(|| self.admit(slot, text, style, scale));
        if self.slots[i]
            .as_ref()
            .is_some_and(|line| line.shape.is_some())
        {
            return;
        }
        self.trim_shapes(remaining);
        let Some(line) = &mut self.slots[i] else {
            unreachable!()
        };
        line.canonical = super::canonical_width(layout, style);
        self.set_shape(
            i,
            Some(SharedShape {
                layout: Arc::clone(layout),
                layout_bytes: bytes,
                width: None,
                range: None,
                touched: true,
                measurement_only: false,
                breaks: None,
            }),
        );
    }

    // Longer paragraphs earn residency on a second distinct width. Only use
    // spare payload bytes, and relinquish them before evicting visible labels.
    pub(super) fn publish_probe(
        &mut self,
        home: usize,
        entry: &super::CachedTextLayout,
        layout: &Arc<TextLayout>,
        width: super::WidthKey,
        range: Option<super::measured::SameLines>,
        admit: bool,
    ) {
        let Some(i) = self.index(home, &entry.text, entry.style(), entry.scale()) else {
            return;
        };
        let Some(line) = self.slots[i].as_ref() else {
            return;
        };
        // A public paragraph already owns a primary shape. Its alternate
        // breaks are retained on demand by the next definite measurement.
        if line.units.is_some() && line.shape.is_some() && Arc::ptr_eq(layout, &entry.layout) {
            return;
        }
        let (credit, measurement_only) = match &line.shape {
            Some(old) => (old.layout_bytes, old.measurement_only),
            None if admit => (0, true),
            None => return,
        };
        let bytes = entry.layout_bytes;
        debug_assert!(bytes >= layout_bytes(layout));
        if bytes > self.payload_budget() - self.used_bytes + credit
            || bytes > self.entry_limit() - line.bytes
        {
            return;
        }
        self.set_shape(
            i,
            Some(SharedShape {
                layout: Arc::clone(layout),
                layout_bytes: bytes,
                width,
                range,
                touched: true,
                measurement_only,
                breaks: None,
            }),
        );
    }

    fn set_shape(&mut self, i: usize, shape: Option<SharedShape>) {
        let Some(line) = &mut self.slots[i] else {
            unreachable!()
        };
        if let Some(old) = line.shape.take() {
            self.used_bytes -= old.charge();
            self.shape_bytes -= old.charge();
            if old.measurement_only {
                self.measurement_bytes -= old.charge();
            }
        }
        if let Some(new) = shape {
            line.touched = true;
            self.used_bytes += new.charge();
            self.shape_bytes += new.charge();
            if new.measurement_only {
                self.measurement_bytes += new.charge();
            }
            line.shape = Some(new);
        }
    }

    fn trim_shapes(&mut self, remaining: usize) {
        while self.used_bytes > remaining && self.shape_bytes != 0 {
            let i = self.shape_hand;
            self.shape_hand = (i + 1) & (self.slot_count - 1);
            if let Some(line) = &mut self.slots[i]
                && let Some(shape) = &mut line.shape
                && (self.measurement_bytes == 0 || shape.measurement_only)
                && !std::mem::take(&mut shape.touched)
            {
                self.set_shape(i, None);
            }
        }
    }

    // A shared projection needs room for both its key and its break data.
    // Prefer retiring older metrics to stranding a just-admitted key without
    // the projection a sibling will need after this slot rotates.
    pub(super) fn publish_paragraph(
        &mut self,
        home: Option<usize>,
        input: super::MeasureInput<'_>,
        metrics: Metrics,
        units: Option<BreakUnits>,
    ) -> Option<Arc<BreakUnits>> {
        let Some(home) = home else {
            return units.map(Arc::new);
        };
        let i = self
            .index(home, input.text, input.style, input.scale)
            .unwrap_or_else(|| self.admit(home, input.text, input.style, input.scale));
        let budget = self.payload_budget();
        let limit = self.entry_limit();
        let line = self.slots[i].as_mut()?;
        line.touched = true;
        line.metrics = metrics;
        let mut units = units?;
        let bytes = units.bytes()
            + if self.unit_bytes.is_none() {
                UNIT_COUNTER_BYTES
            } else {
                0
            };
        // Preserve room for any already admitted key, even if all shared
        // projections stay pinned by nodes through a full clock rotation.
        if bytes > budget - limit {
            return Some(Arc::new(units));
        }
        let remaining = budget - bytes;
        self.trim_shapes(remaining);
        while self.used_bytes > remaining {
            let candidate = self.hand;
            self.hand = (self.hand + 1) & (self.slot_count - 1);
            if candidate != i
                && let Some(line) = &mut self.slots[candidate]
                && !std::mem::take(&mut line.touched)
            {
                self.remove(candidate);
            }
        }
        units.charge_shared(
            self.unit_bytes.get_or_insert_with(Default::default),
            i as u16,
        );
        let units = Arc::new(units);
        self.slots[i].as_mut()?.units = Some(Arc::clone(&units));
        Some(units)
    }

    pub(super) fn measure(
        &mut self,
        home: usize,
        input: super::MeasureInput<'_>,
        admit: bool,
    ) -> Option<&mut SharedLine> {
        let i = self
            .index(home, input.text, input.style, input.scale)
            .or_else(|| admit.then(|| self.admit(home, input.text, input.style, input.scale)))?;
        let Some(line) = &mut self.slots[i] else {
            unreachable!()
        };
        line.touched = true;
        Some(line)
    }

    fn admit(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> usize {
        if self.slots.is_empty() {
            self.slots.reserve_exact(self.slot_count);
            self.slots.resize_with(self.slot_count, || None);
            self.heads.reserve_exact(self.slot_count);
            self.heads.resize(self.slot_count, EMPTY);
        }
        let bytes = key_bytes(text, style);
        let remaining = self.payload_budget() - bytes;
        self.trim_shapes(remaining);
        let slot = loop {
            let candidate = self.hand;
            self.hand = (self.hand + 1) & (self.slot_count - 1);
            if let Some(line) = self.slots[candidate].as_mut() {
                if std::mem::take(&mut line.touched) {
                    continue;
                }
                self.remove(candidate);
            }
            if self.used_bytes <= remaining {
                break candidate;
            }
        };
        self.slots[slot] = Some(SharedLine {
            units: None,
            shape: None,
            bucket: home as u16,
            next: std::mem::replace(&mut self.heads[home], slot as u16),
            metrics: Default::default(),
            scale,
            canonical: None,
            text: text.into(),
            style: style.to_cached(),
            bytes,
            touched: true,
        });
        self.used_bytes += bytes;
        slot
    }

    fn remove(&mut self, slot: usize) {
        self.set_shape(slot, None);
        if let Some(line) = self.slots[slot].take() {
            let head = &mut self.heads[usize::from(line.bucket)];
            if *head == slot as u16 {
                *head = line.next;
            } else {
                let mut cursor = *head;
                while cursor != EMPTY {
                    let Some(prev) = self.slots[usize::from(cursor)].as_mut() else {
                        unreachable!()
                    };
                    if prev.next == slot as u16 {
                        prev.next = line.next;
                        break;
                    }
                    cursor = prev.next;
                }
            }
            self.used_bytes -= line.bytes;
        }
    }
}

impl super::TextLayoutCache {
    // Preserve the current display until paint. A measurement can be
    // speculative and only the matching final width may consume the probe.
    pub(crate) fn stage_paragraph_breaks(&mut self, key: super::LayoutKey, width: f32) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        if !entry.shareable
            || entry.numeric.is_some()
            || entry.glyph_key.is_none()
            || entry.font_rev != Some(self.shaper.font_db_rev)
            || entry.cap_trim.is_some()
        {
            return;
        }
        let Some(current) = entry.line_width else {
            return;
        };
        let target = entry.width_key(Some(width), entry.scale());
        if current == target || entry.probe.as_ref().is_some_and(|p| p.width == target) {
            return;
        }
        let Some(home) = entry.home else { return };
        let pool = &mut self.shaper.short_layouts;
        let Some(i) = pool.index(usize::from(home), &entry.text, entry.style(), entry.scale())
        else {
            return;
        };
        let free = pool.payload_budget() - pool.used_bytes;
        let Some(line) = pool.slots[i].as_mut().filter(|line| line.units.is_some()) else {
            return;
        };
        let Some(shape) = line.shape.as_mut().filter(|s| !s.measurement_only) else {
            return;
        };
        // Shapes can have a different high-water charge after a text edit.
        // A swap must never leave either owner paying for a smaller layout.
        if entry.layout_bytes != shape.layout_bytes {
            return;
        }
        let saved = shape.probe(target);
        let added = shape.remember(entry, current, free);
        pool.used_bytes += added;
        pool.shape_bytes += added;
        let Some(probe) = saved else { return };
        entry.probe = Some(probe);
        self.entries.finish_probe(key, self.entries.budget());
    }
}

fn key_bytes(text: &str, style: ResolvedTextStyle<'_>) -> usize {
    text.len() + style.font_family.len() + style.locale.map_or(0, |s| s.len())
}

fn minimum_slot_bytes() -> usize {
    // One style run and a nine-byte label at the same rate as layout_bytes.
    SLOT_BYTES + layout_bytes(&TextLayout::new()) + (1 + 9) * 256
}

#[cfg(test)]
mod tests {
    use super::super::{DEFAULT_LAYOUT_BUDGET, TextLayoutCache};
    use super::*;

    #[test]
    fn style_hash_distinguishes_line_layout_policies() {
        use crate::text::{
            Alignment, OverflowWrap, TextBoxTrim, TextOverflow, WhiteSpace, WordBreak,
        };
        let hash = |style: TextStyle| {
            let mut state = FxHasher::default();
            hash_resolved_style(style.resolved(16.), 1., &mut state);
            state.finish()
        };
        let baseline = hash(TextStyle::default());
        for style in [
            TextStyle::default().with(|s| s.wrap = false),
            TextStyle::default().with(|s| s.white_space = WhiteSpace::Pre),
            TextStyle::default().with(|s| s.alignment = Alignment::Center),
            TextStyle::default().with(|s| s.overflow_wrap = OverflowWrap::Anywhere),
            TextStyle::default().with(|s| s.word_break = WordBreak::BreakAll),
            TextStyle::default().with(|s| s.text_overflow = TextOverflow::Ellipsis),
            TextStyle::default().with(|s| s.max_lines = std::num::NonZeroU32::new(1)),
            TextStyle::default().with(|s| s.text_box_trim = TextBoxTrim::CapBaseline),
        ] {
            assert_ne!(hash(style), baseline);
        }
    }

    #[test]
    fn equivalent_float_inputs_share_one_shape_and_slot() {
        use crate::{
            NodeKind, NodeStyle, UiTree,
            text::{FontStyle, LineHeight},
        };
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        for i in 0..32 {
            let zero = if i % 2 == 0 { -0. } else { 0. };
            let invalid = f32::from_bits(0x7fc0_0000 + i);
            let style = TextStyle::default().with(|s| {
                s.letter_spacing = zero;
                s.word_spacing = zero;
                s.line_height = LineHeight::Absolute(zero);
                s.font_style = FontStyle::Oblique(Some(invalid));
                s.font_variations.push((*b"wdth", zero));
                s.font_variations.push((*b"wght", invalid));
                s.decoration.thickness = Some(invalid);
                s.decoration.offset = Some(invalid);
            });
            let id = tree.spawn(NodeKind::Text("same".into()), NodeStyle::default());
            cache.shape_glyph_runs((tree.id(), id), "same", style.resolved(16.), None, 1.);
        }
        let pool = &cache.shaper.short_layouts;
        assert_eq!(pool.slots.iter().flatten().count(), 1);
        assert_eq!(pool.hand, 1);
        let style = &pool.slots[0].as_ref().unwrap().style;
        assert_eq!(style.font_variations.as_slice(), &[(*b"wdth", 0.)]);
        assert_eq!(style.font_variations[0].1.to_bits(), 0);
        assert_eq!(style.font_style, FontStyle::Oblique(None));
        assert_eq!(style.decoration.offset, None);
        assert_eq!(style.decoration.thickness, None);
    }

    #[test]
    fn capacity_adapts_without_rounding_down_the_enabled_budget() {
        for (budget, slots) in [
            (0, 0),
            (52 * 1024 / 16, 0),
            (minimum_slot_bytes(), 0),
            (minimum_slot_bytes() + 1, 1),
            (7 * (minimum_slot_bytes() + 1), 4),
            (512 * 1024, 128),
            (usize::MAX, MAX_SLOTS),
        ] {
            let pool = ShortLayouts::new(budget);
            assert_eq!(pool.slot_count, slots);
            assert_eq!(pool.budget(), if slots == 0 { 0 } else { budget });
            assert!(pool.entry_limit() <= MAX_SLOT_BYTES);
        }
    }

    #[test]
    fn comparison_checks_the_original_key_and_collisions_share_a_set() {
        let mut pool = ShortLayouts::new(512 * 1024);
        let style = TextStyle::default();
        let resolved = style.resolved(16.0);
        let layout = Arc::new(TextLayout::new());
        let scale = layout.scale();
        let home = pool.slot("first", resolved, scale).unwrap();
        let (mut collision, mut other) = (None, None);
        for number in 0..2048 {
            let text = number.to_string();
            let slot = pool.slot(&text, resolved, scale).unwrap();
            if slot == home {
                collision = Some(text);
            } else {
                other = Some((slot, text));
            }
            if collision.is_some() && other.is_some() {
                break;
            }
        }
        let collision = collision.unwrap();
        let (other_slot, other) = other.unwrap();
        pool.insert(home, "first", resolved, &layout, layout_bytes(&layout));
        pool.insert(other_slot, &other, resolved, &layout, layout_bytes(&layout));
        assert!(Arc::ptr_eq(
            &pool.get(home, "first", resolved, scale).unwrap(),
            &layout
        ));
        assert!(pool.get(home, &collision, resolved, scale).is_none());
        assert!(
            pool.get(home, "first", style.resolved(17.0), scale)
                .is_none()
        );
        assert!(pool.get(home, "first", resolved, scale + 1.0).is_none());
        pool.insert(home, &collision, resolved, &layout, layout_bytes(&layout));
        assert!(pool.get(home, "first", resolved, scale).is_some());
        assert!(pool.get(home, &collision, resolved, scale).is_some());
        assert!(pool.get(other_slot, &other, resolved, scale).is_some());
        pool.clear();
        assert!(pool.get(home, &collision, resolved, scale).is_none());
        assert_eq!(pool.used_bytes, 0);
        assert_eq!(pool.slots.capacity(), 128);
    }

    fn shaped(
        cache: &mut TextLayoutCache,
        text: &str,
        style: ResolvedTextStyle<'_>,
    ) -> Arc<TextLayout> {
        let mut layout = TextLayout::new();
        cache
            .shaper
            .build(&mut layout, text, None, None, style, 1.0);
        layout.break_all_lines(None);
        assert_eq!(layout.len(), 1);
        Arc::new(layout)
    }

    #[test]
    fn all_default_slots_share_shaped_labels_including_16_32_and_60_byte_labels() {
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        let mut pool = std::mem::replace(&mut cache.shaper.short_layouts, ShortLayouts::new(0));
        assert_eq!(pool.budget(), DEFAULT_LAYOUT_BUDGET / 5);
        let style = TextStyle::default();
        let style = style.resolved(16.0);
        assert!((1024..=2048).contains(&pool.slot_count));
        // Exercise every bucket in batches of the original full-shape working
        // set. All keys must remain resident even when older glyphs are shed.
        let mut occupied = vec![false; pool.slot_count];
        let mut labels = Vec::new();
        for len in [16, 32, 60, 4] {
            for index in 0..65536 {
                let label = format!("{index:0>len$x}");
                assert_eq!(label.len(), len);
                let slot = pool.slot(&label, style, 1.0).unwrap();
                if !occupied[slot] {
                    occupied[slot] = true;
                    labels.push((slot, label));
                    if len != 4 {
                        break;
                    }
                }
            }
        }
        assert_eq!(labels.len(), pool.slot_count);
        for group in labels.chunks(256) {
            let mut layouts = Vec::new();
            for (slot, label) in group {
                let layout = shaped(&mut cache, label, style);
                pool.insert(*slot, label, style, &layout, layout_bytes(&layout));
                layouts.push(layout);
                assert!(pool.used_bytes <= pool.payload_budget());
            }
            for ((slot, text), layout) in group.iter().zip(&layouts) {
                assert!(Arc::ptr_eq(
                    &pool.get(*slot, text, style, 1.).unwrap(),
                    layout
                ));
            }
        }
        for (slot, label) in labels {
            assert!(pool.find(slot, &label, style, 1.).is_some());
        }
    }

    #[test]
    fn folded_probes_cannot_pin_unbilled_paragraph_buffers_after_unmount() {
        use crate::{NodeKind, NodeStyle, UiTree, layout::AvailableSpace, text::WhiteSpace};
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        let page = tree.spawn(NodeKind::Box, NodeStyle::default());
        let rows = (0..192)
            .map(|i| {
                let suffix = char::from(b'a' + i % 26);
                let prefix = char::from(b'a' + i / 26);
                let paragraph = format!("{}{}{}", "abc def ".repeat(40), prefix, suffix);
                let folded = format!("{prefix}{}{suffix}", " ".repeat(130));
                [paragraph, folded].map(|text| {
                    let node = tree
                        .spawn_child(
                            page,
                            NodeKind::Text(text.as_str().into()),
                            NodeStyle::default(),
                        )
                        .unwrap();
                    ((tree.id(), node), text)
                })
            })
            .collect::<Vec<_>>();
        let pre = TextStyle::default().with(|s| s.white_space = WhiteSpace::PreWrap);
        let normal = TextStyle::default().with(|s| s.white_space = WhiteSpace::Normal);
        cache.bind_tree(&tree, 1.);
        let cold = allocation_counter::measure(|| {
            for [(large, paragraph), (small, folded)] in &rows {
                cache.measure_intrinsic(
                    *large,
                    paragraph.as_str(),
                    pre.resolved(10.),
                    AvailableSpace::Definite(120.),
                    1.,
                );
                for width in [5., 15.] {
                    cache.measure_intrinsic(
                        *small,
                        folded.as_str(),
                        normal.resolved(10.),
                        AvailableSpace::Definite(width),
                        1.,
                    );
                }
            }
        });
        assert!(tree.remove_subtree(page));
        let retired = allocation_counter::measure(|| cache.prune_removed(&tree));
        let pool = &cache.shaper.short_layouts;
        let retained = cold.bytes_current + retired.bytes_current;
        assert!(
            retained <= pool.budget() as i64,
            "{retained} bytes retained"
        );
        let probes = pool
            .slots
            .iter()
            .flatten()
            .filter_map(|line| line.shape.as_ref());
        let mut billed = 0;
        for shape in probes {
            assert!(shape.layout_bytes > super::super::MEASURE_SCRATCH_BUDGET);
            assert!(shape.layout_bytes > layout_bytes(&shape.layout));
            billed += shape.layout_bytes;
        }
        assert!(billed > 0);
        assert_eq!(pool.measurement_bytes, billed);
        assert!(cache.measure_scratch.is_none());
        let pool = &mut cache.shaper.short_layouts;
        let keys = pool.used_bytes - billed;
        pool.trim_shapes(keys);
        assert_eq!(
            (pool.used_bytes, pool.shape_bytes, pool.measurement_bytes),
            (keys, 0, 0)
        );
    }

    #[test]
    fn mixed_metrics_and_shapes_stay_inside_the_original_partition() {
        use crate::{NodeKind, NodeStyle, UiTree, layout::AvailableSpace};
        let mut tree = UiTree::new();
        let style = TextStyle::default();
        for budget in [0, 4096, 64 * 1024, 256 * 1024, DEFAULT_LAYOUT_BUDGET] {
            let mut cache = TextLayoutCache::with_budget(budget);
            cache.register_font_bytes(font_test_data::AHEM);
            for i in 0..96 {
                let label = format!("{}!", "words ".repeat(i + 1));
                let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
                cache.measure_intrinsic(
                    (tree.id(), id),
                    label.as_str(),
                    style.resolved(12.),
                    AvailableSpace::Definite(180.),
                    1.,
                );
                cache.measure_intrinsic(
                    (tree.id(), id),
                    label.as_str(),
                    style.resolved(12.),
                    AvailableSpace::Definite(63.),
                    1.,
                );
                let pool = &cache.shaper.short_layouts;
                let probes = pool
                    .slots
                    .iter()
                    .flatten()
                    .filter_map(|line| line.shape.as_ref())
                    .filter(|shape| shape.measurement_only)
                    .map(|shape| shape.layout_bytes)
                    .sum::<usize>();
                assert_eq!(pool.measurement_bytes, probes);
                let keys: usize = pool.slots.iter().flatten().map(|line| line.bytes).sum();
                let shapes: usize = pool
                    .slots
                    .iter()
                    .flatten()
                    .filter_map(|line| line.shape.as_ref())
                    .map(|shape| shape.layout_bytes)
                    .sum();
                assert_eq!(pool.used_bytes, keys + shapes);
                assert_eq!(pool.shape_bytes, shapes);
                assert!(pool.used_bytes <= pool.payload_budget());
                assert!(
                    pool.slots.capacity() * size_of::<Option<SharedLine>>()
                        + pool.heads.capacity() * size_of::<u16>()
                        + pool.used_bytes
                        <= pool.budget()
                );
                let numeric = &cache.shaper.numeric_profiles;
                assert!(numeric.used_bytes() <= numeric.budget());
                assert_eq!(
                    cache.shared_budget
                        + pool.budget()
                        + numeric.budget()
                        + cache.placeholders.budget(),
                    budget
                );
                assert!(cache.entries.used_bytes() <= cache.entry_budget());
            }
        }
    }

    #[test]
    fn keys_that_leave_too_little_room_for_a_shape_preserve_the_visible_set() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut pool = ShortLayouts::new(64 * 1024);
        let style = TextStyle::default();
        let style = style.resolved(16.);
        for i in 0..10 {
            let label = format!("{i}{}", "x".repeat(3600));
            let home = pool.metrics_slot(&label, style, 1.).unwrap();
            pool.admit(home, &label, style, 1.);
        }
        let visible = shaped(&mut cache, "visible", style);
        let slot = pool.slot("visible", style, 1.).unwrap();
        pool.insert(slot, "visible", style, &visible, layout_bytes(&visible));
        let candidate = "y".repeat(120);
        let layout = shaped(&mut cache, &candidate, style);
        let home = pool.slot(&candidate, style, 1.).unwrap();
        assert!(layout_bytes(&layout) + key_bytes(&candidate, style) <= pool.entry_limit());
        assert!(pool.used_bytes - pool.shape_bytes + layout_bytes(&layout) > pool.payload_budget());
        for existing in [false, true] {
            if existing {
                pool.admit(home, &candidate, style, 1.);
            }
            let before = (
                pool.used_bytes,
                pool.shape_bytes,
                pool.hand,
                pool.shape_hand,
            );
            pool.insert(home, &candidate, style, &layout, layout_bytes(&layout));
            assert_eq!(
                (
                    pool.used_bytes,
                    pool.shape_bytes,
                    pool.hand,
                    pool.shape_hand
                ),
                before
            );
            assert!(pool.get(home, &candidate, style, 1.).is_none());
            assert!(Arc::ptr_eq(
                &pool.get(slot, "visible", style, 1.).unwrap(),
                &visible
            ));
        }
    }

    #[test]
    fn small_budget_evicts_under_byte_pressure_but_keeps_an_entry_after_oversized_insert() {
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        let mut pool = ShortLayouts::new(2 * (minimum_slot_bytes() + 1));
        assert_eq!(pool.slot_count, 2);
        let style = TextStyle::default();
        let style = style.resolved(16.0);
        let first = "abcdefghijklmnopqrst";
        let first_slot = pool.slot(first, style, 1.0).unwrap();
        let second = (0..100)
            .map(|index| format!("abcdefghijklmnopqr{index:02}"))
            .find(|text| pool.slot(text, style, 1.0) != Some(first_slot))
            .unwrap();
        let second_slot = pool.slot(&second, style, 1.0).unwrap();
        let first_layout = shaped(&mut cache, first, style);
        let second_layout = shaped(&mut cache, &second, style);
        pool.insert(
            first_slot,
            first,
            style,
            &first_layout,
            layout_bytes(&first_layout),
        );
        assert!(pool.get(first_slot, first, style, 1.0).is_some());
        pool.insert(
            second_slot,
            &second,
            style,
            &second_layout,
            layout_bytes(&second_layout),
        );
        assert!(pool.get(first_slot, first, style, 1.0).is_none());
        assert!(pool.get(second_slot, &second, style, 1.0).is_some());
        assert!(pool.used_bytes <= pool.payload_budget());

        let oversized = "s".repeat(60);
        let layout = shaped(&mut cache, &oversized, style);
        assert!(pool.slot(&oversized, style, 1.0).is_none());
        pool.insert(
            second_slot,
            &oversized,
            style,
            &layout,
            layout_bytes(&layout),
        );
        assert!(pool.get(second_slot, &second, style, 1.0).is_some());
    }
}
