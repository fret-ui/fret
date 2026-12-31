use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use rustc_hash::FxHasher;

use super::{Length, ResolvedTextStyle, TextLayout, TextStyle, hash_resolved_style, layout_bytes};

const MAX_SLOTS: usize = 2048;
const EMPTY: u16 = u16::MAX;
const MAX_TEXT: usize = 256;
const MIN_SLOT_BYTES: usize = 3_584;
const MAX_SLOT_BYTES: usize = 96 * 1024;

pub(super) struct SharedLine {
    pub(super) range: Option<super::measured::SameLines>,
    pub(super) metrics: super::measured::Metrics,
    pub(super) width: super::WidthKey,
    pub(super) canonical: Option<f32>,
    bucket: u16,
    next: u16,
    text: Box<str>,
    style: TextStyle,
    pub(super) layout: Arc<TextLayout>,
    bytes: usize,
    touched: bool,
}

/// A bounded clock LRU of public shapes. Hash chains share the entire slot
/// arena, so colliding labels can coexist even at high occupancy. The font
/// revision scopes the table: TextShaper clears it on every font change.
/// Small budgets prioritize the node LRU until a shared slot can hold a useful shaped label.
pub(super) struct ShortLayouts {
    slots: Vec<Option<SharedLine>>,
    slot_count: usize,
    total_budget: usize,
    used_bytes: usize,
    hand: usize,
    heads: Vec<u16>,
}

impl ShortLayouts {
    pub(super) fn new(budget: usize) -> Self {
        let minimum = minimum_slot_bytes();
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
            heads: Vec::new(),
        }
    }

    pub(super) fn budget(&self) -> usize {
        self.total_budget
    }

    fn payload_budget(&self) -> usize {
        self.total_budget - self.slot_count * (size_of::<Option<SharedLine>>() + size_of::<u16>())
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
    }

    pub(super) fn slot(
        &self,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<usize> {
        if self.slot_count == 0
            || text.is_empty()
            || text.len() > MAX_TEXT
            || style.font_family.len() > MAX_TEXT
            || style.locale.is_some_and(|locale| locale.len() > MAX_TEXT)
            || style.font_features.spilled()
            || style.font_variations.spilled()
            || text.len() * 256 > self.entry_limit()
        {
            return None;
        }
        // The full resolved style and the original bytes are compared on every hit.
        let mut hash = FxHasher::default();
        hash_resolved_style(style, scale, &mut hash);
        text.hash(&mut hash);
        Some(hash.finish() as usize & (self.slot_count - 1))
    }

    pub(super) fn find(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<&mut SharedLine> {
        let mut cursor = *self.heads.get(home)?;
        while cursor != EMPTY {
            let line = self.slots[usize::from(cursor)].as_ref()?;
            if line.text.as_ref() == text
                && line.layout.scale() == scale
                && line.style.font_size == Length::Px(style.font_size)
                && line.style.resolved(style.font_size) == style
            {
                let line = self.slots[usize::from(cursor)].as_mut()?;
                line.touched = true;
                return Some(line);
            }
            cursor = line.next;
        }
        None
    }
    #[cfg(test)]
    fn get(
        &mut self,
        slot: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<Arc<TextLayout>> {
        Some(Arc::clone(&self.find(slot, text, style, scale)?.layout))
    }

    pub(super) fn insert(
        &mut self,
        slot: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        layout: &Arc<TextLayout>,
    ) {
        let bytes = layout_bytes(layout).saturating_add(
            text.len() + style.font_family.len() + style.locale.map_or(0, |s| s.len()),
        );
        if slot >= self.slot_count || bytes > self.entry_limit() {
            return;
        }
        self.slots.reserve_exact(self.slot_count - self.slots.len());
        self.slots.resize_with(self.slot_count, || None);
        self.heads.resize(self.slot_count, EMPTY);
        let home = slot;
        let remaining = self.payload_budget() - bytes;
        let mut free = None;
        while free.is_none() || self.used_bytes > remaining {
            let candidate = self.hand;
            self.hand = (self.hand + 1) & (self.slot_count - 1);
            if let Some(line) = self.slots[candidate].as_mut() {
                if std::mem::take(&mut line.touched) {
                    continue;
                }
                self.remove(candidate);
            }
            free = Some(candidate);
        }
        let Some(slot) = free else { return };
        self.slots[slot] = Some(SharedLine {
            range: None,
            bucket: home as u16,
            next: std::mem::replace(&mut self.heads[home], slot as u16),
            metrics: Default::default(),
            width: None,
            canonical: super::canonical_width(layout, style),
            text: text.into(),
            style: style.to_cached(),
            layout: Arc::clone(layout),
            bytes,
            touched: true,
        });
        self.used_bytes += bytes;
    }

    fn remove(&mut self, slot: usize) {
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

fn minimum_slot_bytes() -> usize {
    MIN_SLOT_BYTES
        .max(size_of::<Option<SharedLine>>() + layout_bytes(&TextLayout::new()) + MAX_TEXT)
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
        pool.insert(home, "first", resolved, &layout);
        pool.insert(other_slot, &other, resolved, &layout);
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
        pool.insert(home, &collision, resolved, &layout);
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
        let mut labels = vec![None; pool.slot_count];
        for len in [16, 32, 60, 4] {
            for index in 0..65536 {
                let label = format!("{index:0>len$x}");
                assert_eq!(label.len(), len);
                let slot = pool.slot(&label, style, 1.0).unwrap();
                if labels[slot].is_none() {
                    let layout = shaped(&mut cache, &label, style);
                    pool.insert(slot, &label, style, &layout);
                    labels[slot] = Some((label, layout));
                    if len != 4 {
                        break;
                    }
                }
            }
        }
        assert!(pool.used_bytes <= pool.payload_budget());
        for (slot, label) in labels.iter().enumerate() {
            let (text, layout) = label.as_ref().unwrap();
            assert!(Arc::ptr_eq(
                &pool.get(slot, text, style, 1.0).unwrap(),
                layout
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
        pool.insert(first_slot, first, style, &first_layout);
        assert!(pool.get(first_slot, first, style, 1.0).is_some());
        pool.insert(second_slot, &second, style, &second_layout);
        assert!(pool.get(first_slot, first, style, 1.0).is_none());
        assert!(pool.get(second_slot, &second, style, 1.0).is_some());
        assert!(pool.used_bytes <= pool.payload_budget());

        let oversized = "s".repeat(60);
        let layout = shaped(&mut cache, &oversized, style);
        assert!(pool.slot(&oversized, style, 1.0).is_none());
        pool.insert(second_slot, &oversized, style, &layout);
        assert!(pool.get(second_slot, &second, style, 1.0).is_some());
    }
}
