use std::{
    hash::{Hash, Hasher},
    sync::{
        Arc, Weak,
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
        let physical = target.map(f32::from_bits);
        let (layout, same_lines) = if target == self.width
            || physical.is_some_and(|w| self.range.is_some_and(|r| r.fits(w)))
        {
            (&self.layout, self.range)
        } else {
            let saved = self.breaks.as_ref()?.previous.iter().flatten().find(|p| {
                p.width == target
                    || physical.is_some_and(|w| p.same_lines.is_some_and(|r| r.fits(w)))
            })?;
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
        headroom: usize,
    ) -> (usize, Option<super::ProbeLayout>) {
        let physical = width.map(f32::from_bits);
        if width == self.width
            || physical.is_some_and(|w| self.range.is_some_and(|r| r.fits(w)))
            || self.breaks.as_ref().is_some_and(|b| {
                b.previous.iter().flatten().any(|p| {
                    p.width == width
                        || physical.is_some_and(|w| p.same_lines.is_some_and(|r| r.fits(w)))
                })
            })
        {
            return (0, None);
        }
        let metadata = if self.breaks.is_none() {
            size_of::<DisplayBreaks>()
        } else {
            0
        };
        let count = self
            .breaks
            .as_ref()
            .map_or(0, |b| b.previous.iter().take_while(|p| p.is_some()).count());
        let grow = count < 4 && metadata.saturating_add(self.layout_bytes) <= headroom;
        if !grow && count == 0 {
            return (0, None);
        }
        let extra = if grow {
            metadata + self.layout_bytes
        } else {
            0
        };
        let history = self.breaks.get_or_insert_with(Default::default);
        let active = if grow { count + 1 } else { count };
        history.previous[..active].rotate_right(1);
        let evicted = history.previous[0].replace(super::ProbeLayout {
            layout: Arc::clone(&entry.layout),
            width,
            cap_trim: None,
            same_lines: entry.same_lines,
        });
        history.bytes += extra - metadata;
        (extra, evicted)
    }

    fn recycle_oldest(&mut self, headroom: usize) -> Option<(super::ProbeLayout, usize)> {
        let history = self.breaks.as_mut()?;
        let count = history.previous.iter().take_while(|p| p.is_some()).count();
        if count == 0 || (count < 4 && self.layout_bytes <= headroom) {
            return None;
        }
        let oldest = history.previous[count - 1].as_ref()?;
        if Arc::strong_count(&oldest.layout) != 1 {
            return None;
        }
        let spare = history.previous[count - 1].take()?;
        history.bytes -= self.layout_bytes;
        Some((spare, self.layout_bytes))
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

struct StagedParagraph {
    text: Box<str>,
    style: TextStyle,
    scale: f32,
    metrics: Metrics,
    units: Weak<BreakUnits>,
}

/// Independent clocks over a single exact-key arena. Glyph eviction leaves
/// the much cheaper measurements intact. Hash chains share the entire slot
/// arena, so colliding labels can coexist even at high occupancy. The font
/// revision scopes the table: TextShaper clears it on every font change.
/// Small budgets prioritize the node LRU until a shared slot can hold a useful shaped label.
pub(super) struct ShortLayouts {
    slots: Vec<Option<SharedLine>>,
    slot_count: usize,
    occupied: usize,
    total_budget: usize,
    used_bytes: usize,
    hand: usize,
    shape_hand: usize,
    shape_bytes: usize,
    measurement_bytes: usize,
    unit_bytes: Option<Arc<AtomicUsize>>,
    heads: Vec<u16>,
    ghost: Vec<[u32; 4]>,
    staged_paragraph: Option<StagedParagraph>,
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
            occupied: 0,
            total_budget: if slot_count == 0 { 0 } else { budget },
            used_bytes: 0,
            hand: 0,
            shape_hand: 0,
            shape_bytes: 0,
            measurement_bytes: 0,
            unit_bytes: None,
            heads: Vec::new(),
            ghost: Vec::new(),
            staged_paragraph: None,
        }
    }

    pub(super) fn budget(&self) -> usize {
        self.total_budget
    }

    fn ghost_budget(&self) -> usize {
        if self.slot_count >= 64 && self.total_budget >= 256 * 1024 {
            self.slot_count * size_of::<[u32; 4]>()
        } else {
            0
        }
    }

    fn payload_budget(&self) -> usize {
        self.total_budget
            - self.slot_count * SLOT_BYTES
            - self.ghost_budget()
            - self
                .unit_bytes
                .as_ref()
                .map_or(0, |bytes| UNIT_COUNTER_BYTES + bytes.load(Relaxed))
    }

    fn shape_soft_budget(&self) -> usize {
        let payload = self.payload_budget();
        if self.ghost_budget() == 0 {
            payload
        } else {
            // Reserve modest headroom for keys and metrics so one-shot keys never
            // sweep-evict hot resident shapes before the slot arena fills.
            let key_headroom = (self.slot_count * 32).min(payload / 8);
            payload.saturating_sub(key_headroom)
        }
    }

    fn entry_limit(&self) -> usize {
        self.payload_budget()
            .min(MAX_SLOT_BYTES - size_of::<Option<SharedLine>>())
    }

    fn break_limit(&self) -> usize {
        self.payload_budget()
            .min(2 * MAX_SLOT_BYTES - size_of::<Option<SharedLine>>())
            .min((self.payload_budget() / 4).max(self.entry_limit()))
    }

    pub(super) fn clear(&mut self) {
        self.slots.clear();
        self.heads.clear();
        self.ghost.clear();
        self.staged_paragraph = None;
        self.occupied = 0;
        self.used_bytes = 0;
        self.hand = 0;
        self.shape_hand = 0;
        self.shape_bytes = 0;
        self.measurement_bytes = 0;
    }

    fn probe_ghost(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> bool {
        if self.ghost.is_empty() {
            self.ghost.reserve_exact(self.slot_count);
            self.ghost.resize(self.slot_count, [0; 4]);
        }
        let fp = key_fingerprint(text, style, scale);
        let bucket = &mut self.ghost[home];
        if let Some(pos) = bucket.iter().position(|&tag| tag == fp) {
            bucket[pos] = 0;
            return true;
        }
        bucket.rotate_right(1);
        bucket[0] = fp;
        false
    }

    /// Eviction-gated 2-hit ghost admission check for keys and optional shapes.
    ///
    /// Returns `(allow_key, allow_shape, promoted)`:
    /// - When `allow_ghost_probe == false` (same-node repeat probe or Layout->Paint on an
    ///   already-measured node), never promotes via the ghost table under eviction pressure.
    /// - Separates key/metrics admission from shape admission so medium one-shot strings
    ///   cannot sweep-evict hot resident `SharedShape`s while still allowing cheap keys into
    ///   unused headroom.
    pub(super) fn check_admit(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        shape_bytes: usize,
        allow_ghost_probe: bool,
    ) -> (bool, bool, bool) {
        if home >= self.slot_count || self.ghost_budget() == 0 {
            return (true, shape_bytes != 0, false);
        }
        let existing = self.index(home, text, style, scale);
        let key = if existing.is_some() {
            0
        } else {
            key_bytes(text, style)
        };
        let payload = self.payload_budget();
        let needs_key_eviction = existing.is_none()
            && (self.occupied >= self.slot_count || self.used_bytes.saturating_add(key) > payload);
        let needs_shape_eviction = shape_bytes != 0
            && (needs_key_eviction
                || self
                    .used_bytes
                    .saturating_add(key)
                    .saturating_add(shape_bytes)
                    > self.shape_soft_budget());
        if !needs_key_eviction && !needs_shape_eviction {
            return (true, shape_bytes != 0, false);
        }
        if let Some(i) = existing
            && self.slots[i].as_ref().is_some_and(|line| line.touched)
        {
            // Resident key was already hit at least twice; allow upgrading it with a shape.
            return (true, shape_bytes != 0, true);
        }
        if !allow_ghost_probe {
            return (!needs_key_eviction, false, false);
        }
        if self.probe_ghost(home, text, style, scale) {
            (true, shape_bytes != 0, true)
        } else {
            (!needs_key_eviction, false, false)
        }
    }

    pub(super) fn peek_staged_paragraph(
        &self,
        input: super::MeasureInput<'_>,
    ) -> Option<(Metrics, Arc<BreakUnits>)> {
        let staged = self.staged_paragraph.as_ref()?;
        if staged.text.as_ref() != input.text
            || staged.scale != input.scale
            || staged.style.font_size != Length::Px(input.style.font_size)
            || staged.style.resolved(input.style.font_size) != input.style
        {
            return None;
        }
        Some((staged.metrics, staged.units.upgrade()?))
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
        self.find_with_touch(home, text, style, scale, true)
    }

    pub(super) fn find_with_touch(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        touch: bool,
    ) -> Option<&mut SharedLine> {
        let i = self.index(home, text, style, scale)?;
        let line = self.slots[i].as_mut()?;
        if touch {
            line.touched = true;
        }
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
        self.shape_with_touch(home, text, style, scale, true)
    }

    pub(super) fn shape_with_touch(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        touch: bool,
    ) -> Option<(&SharedShape, Option<f32>)> {
        let i = self.index(home, text, style, scale)?;
        let line = self.slots[i].as_mut()?;
        let shape = line.shape.as_mut()?;
        if touch {
            line.touched = true;
            shape.touched = true;
        }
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

    #[cfg(test)]
    pub(super) fn insert(
        &mut self,
        slot: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        layout: &Arc<TextLayout>,
        bytes: usize,
    ) {
        self.insert_with_touch(slot, text, style, layout, bytes, true);
    }

    pub(super) fn insert_with_touch(
        &mut self,
        slot: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        layout: &Arc<TextLayout>,
        bytes: usize,
        touched: bool,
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
        // A first-hit fill must never trigger `trim_shapes` even when the caller's
        // high-water scratch buffer (`bytes`) exceeds the pre-shape estimate.
        if !touched
            && self
                .used_bytes
                .saturating_add(new_key)
                .saturating_add(bytes)
                > self.shape_soft_budget()
        {
            return;
        }
        let i =
            existing.unwrap_or_else(|| self.admit_with_touch(slot, text, style, scale, touched));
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
        self.set_shape_with_touch(
            i,
            Some(SharedShape {
                layout: Arc::clone(layout),
                layout_bytes: bytes,
                width: None,
                range: None,
                touched,
                measurement_only: false,
                breaks: None,
            }),
            touched,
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
        let free = self.payload_budget().saturating_sub(self.used_bytes);
        let limit = self.entry_limit();
        let break_limit = self.break_limit();
        let Some(line) = self.slots[i].as_mut() else {
            return;
        };
        // A public paragraph already owns a primary shape. Keep its primary and
        // alternate breaks intact, and record live displayed wraps for siblings.
        if line.units.is_some()
            && let Some(shape) = line.shape.as_mut().filter(|s| !s.measurement_only)
        {
            if !admit
                && Arc::ptr_eq(layout, &entry.layout)
                && range.is_some()
                && entry.cap_trim.is_none()
                && entry.layout_bytes == shape.layout_bytes
            {
                if shape.width.is_none()
                    && shape.breaks.is_none()
                    && entry.glyph_key.is_none()
                    && range.is_some_and(super::measured::SameLines::verified)
                {
                    shape.layout = Arc::clone(layout);
                    shape.width = width;
                    shape.range = range;
                    shape.touched = true;
                } else {
                    let slot_free =
                        break_limit.saturating_sub(line.bytes.saturating_add(shape.charge()));
                    let (added, _) = shape.remember(entry, width, free.min(slot_free));
                    if added != 0 {
                        self.used_bytes += added;
                        self.shape_bytes += added;
                    } else if shape.width.is_none()
                        && shape.breaks.is_none()
                        && range.is_some_and(super::measured::SameLines::verified)
                    {
                        shape.layout = Arc::clone(layout);
                        shape.width = width;
                        shape.range = range;
                        shape.touched = true;
                    }
                }
            }
            return;
        }
        let (credit, measurement_only, old_touched) = match &line.shape {
            Some(old) => (old.charge(), old.measurement_only, old.touched),
            None if admit => (0, true, false),
            None => return,
        };
        let bytes = entry.layout_bytes;
        debug_assert!(bytes >= layout_bytes(layout));
        if bytes > free.saturating_add(credit) || bytes > limit.saturating_sub(line.bytes) {
            return;
        }
        if !old_touched
            && self.used_bytes.saturating_sub(credit).saturating_add(bytes)
                > self.shape_soft_budget()
        {
            return;
        }
        self.set_shape_with_touch(
            i,
            Some(SharedShape {
                layout: Arc::clone(layout),
                layout_bytes: bytes,
                width,
                range,
                touched: old_touched,
                measurement_only,
                breaks: None,
            }),
            old_touched,
        );
    }

    pub(super) fn probe_or_recycle(
        &mut self,
        home: usize,
        entry: &super::CachedTextLayout,
        target: super::WidthKey,
    ) -> Option<super::ProbeLayout> {
        let i = self.index(home, &entry.text, entry.style(), entry.scale())?;
        let free = self.payload_budget().saturating_sub(self.used_bytes);
        let limit = self.break_limit();
        let line = self.slots[i].as_mut()?;
        let shape = line.shape.as_mut().filter(|s| !s.measurement_only)?;
        if entry.layout_bytes != shape.layout_bytes {
            return None;
        }
        shape.touched = true;
        line.touched = true;
        if let Some(hit) = shape.probe(target) {
            return Some(hit);
        }
        if entry.same_lines.is_none()
            || entry
                .probe
                .as_ref()
                .is_some_and(|p| Arc::strong_count(&p.layout) == 1)
        {
            return None;
        }
        let slot_free = limit.saturating_sub(line.bytes.saturating_add(shape.charge()));
        let (spare, freed) = shape.recycle_oldest(free.min(slot_free))?;
        self.used_bytes -= freed;
        self.shape_bytes -= freed;
        Some(spare)
    }

    fn set_shape(&mut self, i: usize, shape: Option<SharedShape>) {
        self.set_shape_with_touch(i, shape, true);
    }

    fn set_shape_with_touch(&mut self, i: usize, shape: Option<SharedShape>, touch_line: bool) {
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
            line.touched |= touch_line;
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
            let mut units = units;
            // When the ghost filter skips slot admission for a one-shot paragraph, still
            // lend strictly idle short-cache headroom to BreakUnits without touching or
            // evicting any resident slot or shape.
            if let Some(u) = units.as_mut() {
                let bytes = u.bytes()
                    + if self.unit_bytes.is_none() {
                        UNIT_COUNTER_BYTES
                    } else {
                        0
                    };
                let spare = self.shape_soft_budget().saturating_sub(self.used_bytes);
                if bytes.saturating_add(self.entry_limit()) <= spare {
                    u.charge_shared(
                        self.unit_bytes.get_or_insert_with(Default::default),
                        u16::MAX,
                    );
                }
            }
            let arc = units.map(Arc::new);
            if let Some(units) = &arc
                && self.ghost_budget() != 0
                && input.text.len() <= MAX_KEY_BYTES
                && input.style.font_family.len() <= MAX_KEY_BYTES
                && input
                    .style
                    .locale
                    .is_none_or(|locale| locale.len() <= MAX_KEY_BYTES)
                && !input.style.font_features.spilled()
                && !input.style.font_variations.spilled()
            {
                self.staged_paragraph = Some(StagedParagraph {
                    text: input.text.into(),
                    style: input.style.to_cached(),
                    scale: input.scale,
                    metrics,
                    units: Arc::downgrade(units),
                });
            }
            return arc;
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

    #[cfg(test)]
    pub(super) fn measure(
        &mut self,
        home: usize,
        input: super::MeasureInput<'_>,
        admit: bool,
    ) -> Option<&mut SharedLine> {
        self.measure_with_touch(home, input, admit, true)
    }

    pub(super) fn measure_with_touch(
        &mut self,
        home: usize,
        input: super::MeasureInput<'_>,
        admit: bool,
        touched: bool,
    ) -> Option<&mut SharedLine> {
        let i = self
            .index(home, input.text, input.style, input.scale)
            .or_else(|| {
                admit.then(|| {
                    self.admit_with_touch(home, input.text, input.style, input.scale, touched)
                })
            })?;
        let Some(line) = &mut self.slots[i] else {
            unreachable!()
        };
        if touched {
            line.touched = true;
        }
        Some(line)
    }

    fn admit(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> usize {
        self.admit_with_touch(home, text, style, scale, true)
    }

    fn admit_with_touch(
        &mut self,
        home: usize,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        touched: bool,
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
            touched,
        });
        self.occupied += 1;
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
            self.occupied -= 1;
            self.used_bytes -= line.bytes;
        }
    }
}

impl super::TextLayoutCache {
    // Preserve the current display until paint. A measurement can be
    // speculative and only the matching final width may consume the probe.
    pub(super) fn stage_paragraph_breaks(
        &mut self,
        key: super::LayoutKey,
        input: super::measured::MeasureInput<'_>,
        width: f32,
    ) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        if !entry.shareable
            || entry.numeric.is_some()
            || entry.glyph_key.is_none()
            || entry.cap_trim.is_some()
            || entry.scale().to_bits() != input.scale.to_bits()
            || !entry.matches(
                input.text,
                None,
                input.style,
                input.scale,
                self.shaper.font_db_rev,
            )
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
        let free = pool.payload_budget().saturating_sub(pool.used_bytes);
        let limit = pool.break_limit();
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
        let (added, evicted) = if entry.same_lines.is_some() {
            let slot_free = limit.saturating_sub(line.bytes.saturating_add(shape.charge()));
            shape.remember(entry, current, free.min(slot_free))
        } else {
            (0, None)
        };
        pool.used_bytes += added;
        pool.shape_bytes += added;
        let probe = saved.or_else(|| {
            evicted.filter(|spare| {
                Arc::strong_count(&spare.layout) == 1
                    && entry
                        .probe
                        .as_ref()
                        .is_none_or(|existing| Arc::strong_count(&existing.layout) > 1)
            })
        });
        let Some(probe) = probe else { return };
        entry.probe = Some(probe);
        self.entries.finish_probe(key, self.entry_budget());
    }
}

fn key_bytes(text: &str, style: ResolvedTextStyle<'_>) -> usize {
    text.len() + style.font_family.len() + style.locale.map_or(0, |s| s.len())
}

fn key_fingerprint(text: &str, style: ResolvedTextStyle<'_>, scale: f32) -> u32 {
    let mut hash = FxHasher::default();
    hash_resolved_style(style, scale, &mut hash);
    text.hash(&mut hash);
    let mixed = hash.finish().wrapping_mul(0x9e37_79b9_7f4a_7c15);
    ((mixed >> 32) as u32 ^ (mixed as u32)) | 1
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
                    .map(SharedShape::charge)
                    .sum::<usize>();
                assert_eq!(pool.measurement_bytes, probes);
                let keys: usize = pool.slots.iter().flatten().map(|line| line.bytes).sum();
                let shapes: usize = pool
                    .slots
                    .iter()
                    .flatten()
                    .filter_map(|line| line.shape.as_ref())
                    .map(SharedShape::charge)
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

    #[test]
    fn stage_paragraph_breaks_ignores_stale_content_scale_and_rich_and_respects_entry_budget() {
        use crate::{
            NodeKind, NodeStyle, UiTree,
            layout::AvailableSpace,
            text::{RichText, TextContent, TextPresentation},
        };
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut tree = UiTree::new();
        let style = TextStyle::default();
        let resolved = style.resolved(14.);
        let t1 = "The river path is open again after the rain. We can meet by the old bridge before lunch and walk along the quiet valley together.";
        let t2 = "A completely different paragraph with distinct words and line breaks that must never inherit stale staged probes from another text.";
        assert!(t1.len() * 256 > super::super::MEASURE_SCRATCH_BUDGET);
        let id = tree.spawn(NodeKind::Text(t1.into()), NodeStyle::default());
        let key = (tree.id(), id);
        let opts = (TextPresentation::default(), None, false, false);

        // Measure and paint T1 across three widths so W2 is resident in DisplayBreaks
        // while the live entry sits at W3 with no W2 probe staged.
        for w in [220., 160., 120.] {
            cache.measure_leaf(
                key,
                t1.into(),
                resolved,
                (AvailableSpace::Definite(w), 1.),
                opts,
            );
            assert!(cache.has_break_units(key));
            cache.shape_glyph_runs(key, t1, resolved, Some(w), 1.);
            assert!(cache.entries.used_bytes() <= cache.entry_budget());
        }
        let w2_key = cache.entries.get(key).unwrap().width_key(Some(160.), 1.);
        assert_ne!(cache.entries.get(key).unwrap().line_width, Some(w2_key));

        // 1. Switch node to T2 and measure at W2: must not stage T1's probe.
        cache.measure_leaf(
            key,
            t2.into(),
            resolved,
            (AvailableSpace::Definite(160.), 1.),
            opts,
        );
        assert!(cache.entries.used_bytes() <= cache.entry_budget());
        if let Some(entry) = cache.entries.get(key) {
            assert!(entry.text == t2 || entry.probe.as_ref().is_none_or(|p| p.width != w2_key));
        }

        // Re-establish T1 at W3.
        cache.measure_leaf(
            key,
            t1.into(),
            resolved,
            (AvailableSpace::Definite(120.), 1.),
            opts,
        );
        cache.shape_glyph_runs(key, t1, resolved, Some(120.), 1.);
        if let Some(entry) = cache.entries.get_mut(key) {
            entry.probe = None;
        }

        // 2. Measure same text T1 at scale 2.0: must not stage scale-1.0 W2 probe.
        cache.measure_leaf(
            key,
            t1.into(),
            resolved,
            (AvailableSpace::Definite(160.), 2.),
            opts,
        );
        assert!(cache.entries.used_bytes() <= cache.entry_budget());
        if let Some(entry) = cache.entries.get(key) {
            assert!(
                entry.scale().to_bits() == 2.0_f32.to_bits()
                    || entry.probe.as_ref().is_none_or(|p| p.width != w2_key)
            );
        }

        // Re-establish T1 at W3.
        cache.measure_leaf(
            key,
            t1.into(),
            resolved,
            (AvailableSpace::Definite(120.), 1.),
            opts,
        );
        cache.shape_glyph_runs(key, t1, resolved, Some(120.), 1.);
        if let Some(entry) = cache.entries.get_mut(key) {
            entry.probe = None;
        }

        // 3. Measure as RichText at W2: must not stage plain T1 probe.
        let rich = Arc::new(RichText::new(t1.into()));
        cache.measure_leaf(
            key,
            TextContent::Rich(&rich),
            resolved,
            (AvailableSpace::Definite(160.), 1.),
            opts,
        );
        assert!(cache.entries.used_bytes() <= cache.entry_budget());
        if let Some(entry) = cache.entries.get(key) {
            assert!(entry.rich.is_some() || entry.probe.as_ref().is_none_or(|p| p.width != w2_key));
        }

        // 4. Matching (T1, resolved, 1.0) at W2 stages the cached probe and stays within budget.
        cache.measure_leaf(
            key,
            t1.into(),
            resolved,
            (AvailableSpace::Definite(120.), 1.),
            opts,
        );
        cache.shape_glyph_runs(key, t1, resolved, Some(120.), 1.);
        if let Some(entry) = cache.entries.get_mut(key) {
            entry.probe = None;
        }
        cache.measure_leaf(
            key,
            t1.into(),
            resolved,
            (AvailableSpace::Definite(160.), 1.),
            opts,
        );
        assert!(cache.entries.used_bytes() <= cache.entry_budget());
        assert_eq!(
            cache
                .entries
                .get(key)
                .and_then(|e| e.probe.as_ref())
                .map(|p| p.width),
            Some(w2_key)
        );

        // 5. Tight budget: staging a cached probe must clamp against live entry_budget().
        let mut tight = TextLayoutCache::with_budget(512 * 1024);
        tight.register_font_bytes(ttf_noto_sans::REGULAR);
        for w in [220., 160., 220., 160.] {
            tight.measure_leaf(
                key,
                t1.into(),
                resolved,
                (AvailableSpace::Definite(w), 1.),
                opts,
            );
            assert!(tight.entries.used_bytes() <= tight.entry_budget());
            tight.shape_glyph_runs(key, t1, resolved, Some(w), 1.);
            assert!(tight.entries.used_bytes() <= tight.entry_budget());
        }
    }

    #[test]
    fn break_all_six_width_cycle_reuses_layout_in_place_without_cloning() {
        use crate::{
            NodeKind, NodeStyle, UiTree,
            layout::AvailableSpace,
            text::{TextPresentation, WordBreak},
        };
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut tree = UiTree::new();
        let text = "abcdefghijklm nopqrstu ".repeat(6);
        let style = TextStyle::default().with(|s| s.word_break = WordBreak::BreakAll);
        let resolved = style.resolved(14.);
        let id = tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default());
        let key = (tree.id(), id);
        let opts = (TextPresentation::default(), None, false, false);
        let widths = [80., 90., 100., 110., 120., 130.];

        let step = |cache: &mut TextLayoutCache, w: f32| {
            cache.measure_leaf(
                key,
                text.as_str().into(),
                resolved,
                (AvailableSpace::Definite(w), 1.),
                opts,
            );
            cache.shape_glyph_runs(key, text.as_str(), resolved, Some(w), 1.);
        };
        for _ in 0..2 {
            for &w in &widths {
                step(&mut cache, w);
            }
        }
        assert!(cache.has_break_units(key));
        let ptr = Arc::as_ptr(&cache.entries.get(key).unwrap().layout);
        let shapes = cache.shape_count();
        let warm = allocation_counter::measure(|| {
            for &w in &widths {
                step(&mut cache, w);
                let entry = cache.entries.get(key).unwrap();
                assert_eq!(Arc::as_ptr(&entry.layout), ptr, "layout deep-cloned at {w}");
                assert_eq!(Arc::strong_count(&entry.layout), 1);
            }
        });
        assert_eq!(cache.shape_count(), shapes);
        // Compare against pure Parley line breaking on an owned layout: zero extra clones.
        let mut standalone = TextLayout::new();
        cache
            .shaper
            .build(&mut standalone, &text, None, None, resolved, 1.);
        for &w in &widths {
            super::super::break_text_lines(&mut standalone, Some(w.to_bits()));
        }
        let baseline = allocation_counter::measure(|| {
            for &w in &widths {
                super::super::break_text_lines(&mut standalone, Some(w.to_bits()));
            }
        });
        assert!(
            warm.bytes_total <= baseline.bytes_total,
            "warm {warm:?} exceeded standalone break_text_lines {baseline:?}"
        );
    }

    #[test]
    fn display_breaks_cap_rotation_and_charge_accounting_stay_exact() {
        use crate::{NodeKind, NodeStyle, UiTree, layout::AvailableSpace, text::TextPresentation};
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut tree = UiTree::new();
        let style = TextStyle::default();
        let resolved = style.resolved(14.);
        let opts = (TextPresentation::default(), None, false, false);

        // Exercise 6-width rotation on a medium paragraph and verify exact accounting.
        let medium = "The river path is open again after the rain. We can meet by the old bridge before lunch and walk along the quiet valley together.";
        assert!(medium.len() * 256 > super::super::MEASURE_SCRATCH_BUDGET);
        let id = tree.spawn(NodeKind::Text(medium.into()), NodeStyle::default());
        let key = (tree.id(), id);
        let check_pool = |pool: &ShortLayouts| {
            let keys: usize = pool.slots.iter().flatten().map(|line| line.bytes).sum();
            let shapes: usize = pool
                .slots
                .iter()
                .flatten()
                .filter_map(|line| line.shape.as_ref())
                .map(SharedShape::charge)
                .sum();
            let probes: usize = pool
                .slots
                .iter()
                .flatten()
                .filter_map(|line| line.shape.as_ref())
                .filter(|shape| shape.measurement_only)
                .map(SharedShape::charge)
                .sum();
            assert_eq!(pool.used_bytes, keys + shapes);
            assert_eq!(pool.shape_bytes, shapes);
            assert_eq!(pool.measurement_bytes, probes);
            assert!(pool.used_bytes <= pool.payload_budget());
            for line in pool.slots.iter().flatten() {
                if let Some(shape) = &line.shape {
                    assert!(line.bytes + shape.charge() <= pool.break_limit());
                }
            }
        };
        for &w in &[320., 260., 220., 180., 140., 110., 90., 260.] {
            cache.measure_leaf(
                key,
                medium.into(),
                resolved,
                (AvailableSpace::Definite(w), 1.),
                opts,
            );
            cache.shape_glyph_runs(key, medium, resolved, Some(w), 1.);
            check_pool(&cache.shaper.short_layouts);
        }
        // Large paragraph near MAX_SLOT_BYTES must stay capped by break_limit (never 5x96 KiB).
        let large =
            "The quick brown fox jumps over the lazy dog beside the quiet river path. ".repeat(4);
        assert!(large.len() > 280);
        let large_id = tree.spawn(NodeKind::Text(large.as_str().into()), NodeStyle::default());
        let large_key = (tree.id(), large_id);
        for &w in &[400., 300., 240., 180., 140., 110.] {
            cache.measure_leaf(
                large_key,
                large.as_str().into(),
                resolved,
                (AvailableSpace::Definite(w), 1.),
                opts,
            );
            cache.shape_glyph_runs(large_key, large.as_str(), resolved, Some(w), 1.);
            check_pool(&cache.shaper.short_layouts);
        }

        // Verify trim_shapes and remove reclaim full charge() including DisplayBreaks.
        let pool = &mut cache.shaper.short_layouts;
        let keys: usize = pool.slots.iter().flatten().map(|line| line.bytes).sum();
        assert!(pool.shape_bytes > 0);
        pool.trim_shapes(keys);
        assert_eq!(
            (pool.used_bytes, pool.shape_bytes, pool.measurement_bytes),
            (keys, 0, 0)
        );

        // Repopulate DisplayBreaks on `medium` via a fresh node, then remove its slot directly.
        let key2 = (
            tree.id(),
            tree.spawn(NodeKind::Text(medium.into()), NodeStyle::default()),
        );
        for &w in &[260., 180., 120.] {
            cache.measure_leaf(
                key2,
                medium.into(),
                resolved,
                (AvailableSpace::Definite(w), 1.),
                opts,
            );
            cache.shape_glyph_runs(key2, medium, resolved, Some(w), 1.);
        }
        let home = cache
            .shaper
            .short_layouts
            .metrics_slot(medium, resolved, 1.)
            .unwrap();
        let slot = cache
            .shaper
            .short_layouts
            .index(home, medium, resolved, 1.)
            .unwrap();
        assert!(
            cache.shaper.short_layouts.slots[slot]
                .as_ref()
                .unwrap()
                .shape
                .as_ref()
                .unwrap()
                .breaks
                .is_some()
        );
        cache.shaper.short_layouts.remove(slot);
        check_pool(&cache.shaper.short_layouts);
    }

    #[test]
    fn sibling_first_paint_shares_wrapped_display_breaks_and_probes_preserve_primary() {
        use crate::{NodeKind, NodeStyle, UiTree, layout::AvailableSpace, text::TextPresentation};
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut tree = UiTree::new();
        let style = TextStyle::default();
        let resolved = style.resolved(14.);
        let paragraph = "The river path is open again after the rain. We can meet by the old bridge before lunch and walk along the quiet valley together.";
        assert!(paragraph.len() * 256 > super::super::MEASURE_SCRATCH_BUDGET);
        let opts = (TextPresentation::default(), None, false, false);
        let nodes: Vec<_> = (0..12)
            .map(|_| {
                (
                    tree.id(),
                    tree.spawn(NodeKind::Text(paragraph.into()), NodeStyle::default()),
                )
            })
            .collect();

        // Measure all siblings so BreakUnits are shared in ShortLayouts.
        for &key in &nodes {
            cache.measure_leaf(
                key,
                paragraph.into(),
                resolved,
                (AvailableSpace::Definite(180.), 1.),
                opts,
            );
            assert!(cache.has_break_units(key));
        }

        // Sibling 0 paints at W1=180 (primary) and then at W2=130 (DisplayBreaks).
        cache.shape_glyph_runs(nodes[0], paragraph, resolved, Some(180.), 1.);
        let shared_w1 = Arc::clone(&cache.entries.get(nodes[0]).unwrap().layout);
        cache.measure_leaf(
            nodes[0],
            paragraph.into(),
            resolved,
            (AvailableSpace::Definite(130.), 1.),
            opts,
        );
        cache.shape_glyph_runs(nodes[0], paragraph, resolved, Some(130.), 1.);
        let shared_w2 = Arc::clone(&cache.entries.get(nodes[0]).unwrap().layout);
        assert!(!Arc::ptr_eq(&shared_w1, &shared_w2));

        // A measurement-only publish_probe on the matching slot must never wipe out
        // the primary shape or its DisplayBreaks history.
        let home = cache
            .shaper
            .short_layouts
            .metrics_slot(paragraph, resolved, 1.)
            .unwrap();
        let probe_arc = Arc::new(TextLayout::new());
        let entry0 = cache.entries.get(nodes[0]).unwrap();
        cache.shaper.short_layouts.publish_probe(
            home,
            entry0,
            &probe_arc,
            Some(99_f32.to_bits()),
            None,
            true,
        );
        let slot = cache
            .shaper
            .short_layouts
            .index(home, paragraph, resolved, 1.)
            .unwrap();
        let shape = cache.shaper.short_layouts.slots[slot]
            .as_ref()
            .unwrap()
            .shape
            .as_ref()
            .unwrap();
        assert!(!shape.measurement_only);
        assert!(Arc::ptr_eq(&shape.layout, &shared_w1));
        assert!(shape.breaks.is_some());

        // Subsequent siblings painting W1 and W2 for the very first time must share the
        // cached Arc<TextLayout> directly without reshaping or cloning TextLayout.
        let shapes_before = cache.shape_count();
        let sibling_allocs = allocation_counter::measure(|| {
            for &key in &nodes[1..6] {
                cache.shape_glyph_runs(key, paragraph, resolved, Some(180.), 1.);
                assert!(Arc::ptr_eq(
                    &cache.entries.get(key).unwrap().layout,
                    &shared_w1
                ));
            }
            for &key in &nodes[6..12] {
                cache.shape_glyph_runs(key, paragraph, resolved, Some(130.), 1.);
                assert!(Arc::ptr_eq(
                    &cache.entries.get(key).unwrap().layout,
                    &shared_w2
                ));
            }
        });
        assert_eq!(cache.shape_count(), shapes_before);
        // Each sibling only allocates its positioned glyph Vec + Entries slot, never a Parley TextLayout.
        let single_layout_bytes = layout_bytes(&shared_w1) as u64;
        assert!(
            sibling_allocs.bytes_total < (nodes.len() - 1) as u64 * single_layout_bytes,
            "siblings cloned layouts: {sibling_allocs:?} vs layout_bytes={single_layout_bytes}"
        );
    }

    #[test]
    fn scan_resistant_admission_preserves_hot_labels_across_6000_unique_strings() {
        use crate::{NodeKind, NodeStyle, UiTree, layout::AvailableSpace};

        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut tree = UiTree::new();
        // Use Alignment::Center on non-digit labels so every miss exercises ShortLayouts
        // directly rather than the numeric profile fast path.
        let style = TextStyle::default().with(|s| s.alignment = crate::text::Alignment::Center);
        let resolved = style.resolved(14.0);
        let width = AvailableSpace::Definite(220.0);

        let hot_labels: Vec<String> = (0..128)
            .map(|i| {
                format!(
                    "Status {}{}",
                    char::from(b'A' + (i / 26) as u8),
                    char::from(b'A' + (i % 26) as u8)
                )
            })
            .collect();

        // Warm hot labels twice (both measure and paint) so both metrics and SharedShapes
        // are marked touched in ShortLayouts.
        let mut hot_arcs = Vec::with_capacity(hot_labels.len());
        for pass in 0..2 {
            for label in &hot_labels {
                let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
                let key = (tree.id(), id);
                cache.measure_intrinsic(key, label.as_str(), resolved, width, 1.0);
                cache.shape_glyph_runs(key, label.as_str(), resolved, Some(220.0), 1.0);
                if pass == 1 {
                    let slot = cache
                        .shaper
                        .short_layouts
                        .slot(label.as_str(), resolved, 1.0)
                        .unwrap();
                    let shared = Arc::clone(
                        &cache
                            .shaper
                            .short_layouts
                            .shape(slot, label.as_str(), resolved, 1.0)
                            .unwrap()
                            .0
                            .layout,
                    );
                    assert!(Arc::ptr_eq(
                        &cache.entries.get(key).unwrap().layout,
                        &shared
                    ));
                    hot_arcs.push(shared);
                }
            }
        }
        let hot_shapes = cache.shape_count();
        assert_eq!(hot_shapes, hot_labels.len() as u64);

        // Stream 6,000 one-shot unique non-digit strings through BOTH multi-width measurement
        // and same-node Layout->Paint, interleaved with unique long wrapping paragraphs.
        let para_style = TextStyle::default();
        let para_resolved = para_style.resolved(14.0);
        let leaf_opts = (crate::text::TextPresentation::default(), None, false, false);
        for i in 0..6000 {
            let a = char::from(b'a' + (i / (26 * 26)) as u8);
            let b = char::from(b'a' + ((i / 26) % 26) as u8);
            let c = char::from(b'a' + (i % 26) as u8);
            let unique = format!("one-shot-item-{a}{b}{c}-payload-bytes");
            let id = tree.spawn(NodeKind::Text(unique.as_str().into()), NodeStyle::default());
            let key = (tree.id(), id);
            // Multi-width probe + same-node paint must NOT self-promote via ghost filter.
            cache.measure_intrinsic(key, unique.as_str(), resolved, width, 1.0);
            cache.measure_intrinsic(
                key,
                unique.as_str(),
                resolved,
                AvailableSpace::Definite(180.0),
                1.0,
            );
            if i % 10 == 0 {
                cache.shape_glyph_runs(key, unique.as_str(), resolved, Some(220.0), 1.0);
            }
            if i % 25 == 0 {
                let long_para = format!(
                    "Unique paragraph {a}{b}{c} with enough words to exceed the scratch budget and exercise BreakUnits publication without evicting hot labels or shapes from the shared short cache."
                );
                let pid = tree.spawn(
                    NodeKind::Text(long_para.as_str().into()),
                    NodeStyle::default(),
                );
                cache.measure_leaf(
                    (tree.id(), pid),
                    long_para.as_str().into(),
                    para_resolved,
                    (AvailableSpace::Definite(240.0), 1.0),
                    leaf_opts,
                );
            }
        }

        // All hot labels must retain BOTH their metrics AND their exact resident SharedShapes.
        let before_recheck = cache.shape_count();
        for (label, expected_arc) in hot_labels.iter().zip(&hot_arcs) {
            let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
            let key = (tree.id(), id);
            cache.measure_intrinsic(key, label.as_str(), resolved, width, 1.0);
            cache.shape_glyph_runs(key, label.as_str(), resolved, Some(220.0), 1.0);
            assert!(
                Arc::ptr_eq(&cache.entries.get(key).unwrap().layout, expected_arc),
                "hot label {label:?} lost its resident SharedShape during 6,000-string scan"
            );
        }
        assert_eq!(
            cache.shape_count(),
            before_recheck,
            "streaming 6,000 unique strings evicted previously hot labels from ShortLayouts"
        );

        // A genuinely repeated label arriving after the scan must still promote on its
        // second appearance and hit from the third appearance onward.
        let newcomer = "New Repeated Badge";
        let n1 = tree.spawn(NodeKind::Text(newcomer.into()), NodeStyle::default());
        let n2 = tree.spawn(NodeKind::Text(newcomer.into()), NodeStyle::default());
        let n3 = tree.spawn(NodeKind::Text(newcomer.into()), NodeStyle::default());
        cache.measure_intrinsic((tree.id(), n1), newcomer, resolved, width, 1.0);
        cache.measure_intrinsic((tree.id(), n2), newcomer, resolved, width, 1.0);
        let after_second = cache.shape_count();
        cache.measure_intrinsic((tree.id(), n3), newcomer, resolved, width, 1.0);
        assert_eq!(
            cache.shape_count(),
            after_second,
            "new repeated label must promote via ghost table on 2nd hit and hit on 3rd"
        );

        // Total ShortLayouts memory (including ghost table) must remain inside its budget.
        let pool = &cache.shaper.short_layouts;
        assert!(pool.used_bytes <= pool.payload_budget());
        assert!(
            pool.slots.capacity() * size_of::<Option<SharedLine>>()
                + pool.heads.capacity() * size_of::<u16>()
                + pool.ghost.capacity() * size_of::<[u32; 4]>()
                + pool.used_bytes
                <= pool.budget()
        );
    }
}
