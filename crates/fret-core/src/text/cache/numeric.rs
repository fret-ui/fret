mod font_proof;

use std::collections::VecDeque;

use fret_render::{GlyphKey, PositionedGlyph};
use parley::{PositionedLayoutItem, fontique::QueryFont, layout::Glyph};
use rustc_hash::FxHashMap;
use skrifa::{FontRef, MetadataProvider, instance::LocationRef};
use smallvec::SmallVec;

use super::{
    Alignment, AvailableSpace, CapTrim, FirstLine, Length, MeasuredText, ResolvedTextStyle,
    TextDirection, TextLayout, TextShaper, TextStyle, text_block,
};

const MAX_PROFILES: usize = 8;
const MAX_COUNTER_BYTES: usize = 64;
const DIGITS: u128 = 0x3ff_u128 << b'0';

#[derive(Clone, Copy, Debug)]
pub(super) struct NumericLine {
    pub scale: f32,
    pub advance: f32,
    pub offset: f32,
    pub align_width: super::WidthKey,
    pub height: f32,
    pub trim: Option<CapTrim>,
    pub measured: MeasuredText,
}

impl NumericLine {
    pub(super) fn fits(self, style: ResolvedTextStyle<'_>, width: AvailableSpace) -> bool {
        match width {
            AvailableSpace::MaxContent => true,
            AvailableSpace::MinContent => !style.wraps(),
            AvailableSpace::Definite(width) => {
                (!style.wraps() && !style.text_overflow.is_ellipsis())
                    || super::fits_single_line(
                        (width * self.scale).max(0.0),
                        self.advance,
                        style.text_overflow.is_ellipsis(),
                    )
            }
        }
    }

    pub(super) fn matches_width(self, style: ResolvedTextStyle<'_>, width: AvailableSpace) -> bool {
        if !self.fits(style, width) {
            return false;
        }
        if matches!(
            style.alignment,
            Alignment::Start | Alignment::Left | Alignment::Justify
        ) {
            return true;
        }
        let target = match width {
            AvailableSpace::Definite(w) => {
                let physical = w * self.scale;
                if physical.is_finite() && physical >= f32::MAX {
                    return false;
                }
                physical.is_finite().then(|| physical.max(0.0).to_bits())
            }
            _ => None,
        };
        self.align_width == target
    }
}

struct Profile {
    style: TextStyle,
    repertoire: u128,
    scale: f32,
    data: ProfileData,
}

enum ProfileData {
    // No primary face for this style in the current font database. Unlike an
    // alphabet rejection this applies to every spelling, including subsets.
    Unavailable,
    Rejected,
    // No digit has requested a shape yet. This proof covers the entire mask.
    Monospaced,
    Ready(NumericGlyphs),
}

pub(super) struct NumericProfiles {
    entries: VecDeque<Profile>,
    budget: usize,
    #[cfg(test)]
    pub(super) probes: usize,
}

impl Profile {
    fn heap_bytes(&self) -> usize {
        let style = super::measured::style_heap_bytes(&self.style);
        let ProfileData::Ready(glyphs) = &self.data else {
            return style;
        };
        // Immutable maps have no tombstones. Round usable capacity back up
        // to buckets and charge control bytes, including the trailing group.
        let capacity = glyphs.pairs.capacity();
        let pairs = if capacity == 0 {
            0
        } else {
            capacity.next_power_of_two() * (size_of::<((u8, u8), f32)>() + 1) + 16
        };
        style
            + size_of::<[Glyph; 128]>()
            + pairs
            + glyphs.excluded.capacity() * size_of::<(u8, u8)>()
    }
}

struct NumericGlyphs {
    key: GlyphKey,
    table: Box<[Glyph; 128]>,
    pairs: FxHashMap<(u8, u8), f32>,
    excluded: Vec<(u8, u8)>,
    leading_space: Option<bool>,
    uniform_digits: bool,
    monospaced: bool,
    line: NumericLine,
    baseline: f32,
}

impl TextShaper {
    pub(super) fn prepare_numeric(
        &mut self,
        key: super::LayoutKey,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        (width, checked): (AvailableSpace, bool),
        out: &mut Vec<PositionedGlyph>,
    ) -> Option<NumericLine> {
        if !matches!(
            style.alignment,
            Alignment::Start
                | Alignment::End
                | Alignment::Left
                | Alignment::Right
                | Alignment::Center
        ) || style.direction == TextDirection::Rtl
            || style.letter_spacing != 0.0
            || style.word_spacing != 0.0
            || !style.font_features.is_empty()
            || !style.decoration.line.is_empty()
            || style.font_family.len() > MAX_COUNTER_BYTES
            || style
                .locale
                .is_some_and(|locale| locale.len() > MAX_COUNTER_BYTES)
            || !style.font_variations.is_empty()
            || (width == AvailableSpace::MinContent && style.wraps())
        {
            return None;
        }
        if text.is_empty() || text.len() > MAX_COUNTER_BYTES || text.ends_with(' ') {
            return None;
        }
        let repertoire = repertoire(text)?;
        // Keep centered non-digit labels on the full shared-shape path.
        if style.alignment == Alignment::Center && repertoire & DIGITS == 0 {
            return None;
        }
        // Tiny unwrapped switches already share complete shapes. Keep their
        // geometry available for alternating display and semantic queries.
        if !style.wraps()
            && text.len() <= 3
            && text.bytes().filter(u8::is_ascii_alphabetic).count() >= 2
        {
            return None;
        }
        let mut profile_style = style;
        profile_style.alignment = Alignment::Start;
        let profile = if checked {
            self.numeric_profiles.ready(text.starts_with(' '))?
        } else {
            self.profile(key, repertoire, profile_style, scale, text.starts_with(' '))?
        };
        // Monospaced labels with no positioning benefit from preserving a
        // complete shared shape for wrap and editor transitions.
        if repertoire & DIGITS == 0 && profile.monospaced {
            return None;
        }
        if !profile.excluded.is_empty() {
            let mut previous = 0;
            for ch in text.chars() {
                let current = code(ch)?;
                if profile.excluded.binary_search(&(previous, current)).is_ok() {
                    return None;
                }
                previous = current;
            }
        }
        let mut line = profile.line;
        let step_advance = |code: u8, next: u8| {
            let glyph = profile.table[usize::from(code)];
            if code.is_ascii_digit() || next.is_ascii_digit() || next == 0 {
                glyph.advance
            } else {
                profile
                    .pairs
                    .get(&(code, next))
                    .copied()
                    .unwrap_or(glyph.advance)
            }
        };
        let aligned_box = match (style.alignment, width) {
            (
                Alignment::End | Alignment::Right | Alignment::Center,
                AvailableSpace::Definite(w),
            ) => {
                let physical = w * scale;
                // Parley treats max_advance >= f32::MAX as unbounded width; fall back
                // cleanly so width_key and alignment offset stay exact.
                if physical.is_finite() && physical >= f32::MAX {
                    return None;
                }
                physical.is_finite().then(|| physical.max(0.0))
            }
            _ => None,
        };
        let (advance, offset) = if let Some(target) = aligned_box {
            let mut total = 0.0;
            if text.is_ascii() {
                let bytes = text.as_bytes();
                for (i, &byte) in bytes.iter().enumerate() {
                    total += step_advance(byte, bytes.get(i + 1).copied().unwrap_or_default());
                }
            } else {
                let mut chars = text.char_indices().peekable();
                while let Some((_, ch)) = chars.next() {
                    total += step_advance(
                        code(ch)?,
                        chars.peek().and_then(|&(_, c)| code(c)).unwrap_or_default(),
                    );
                }
            }
            let free = target - total;
            let offset = if free > 0.0 {
                if style.alignment == Alignment::Center {
                    free * 0.5
                } else {
                    free
                }
            } else {
                0.0
            };
            (Some(total), offset)
        } else {
            (None, 0.0)
        };
        let mut pen = offset;
        out.clear();
        out.reserve(text.len().max(8));
        let mut push = |code: u8, next: u8| {
            let glyph = profile.table[usize::from(code)];
            out.push(PositionedGlyph {
                key: GlyphKey {
                    glyph_id: glyph.id as u16,
                    ..profile.key
                },
                x: (glyph.x + pen) / scale,
                y: (glyph.y + profile.baseline) / scale,
            });
            pen += step_advance(code, next);
        };
        if text.is_ascii() {
            let bytes = text.as_bytes();
            for (i, &byte) in bytes.iter().enumerate() {
                push(byte, bytes.get(i + 1).copied().unwrap_or_default());
            }
        } else {
            let mut chars = text.char_indices().peekable();
            while let Some((_, ch)) = chars.next() {
                push(
                    code(ch)?,
                    chars.peek().and_then(|&(_, c)| code(c)).unwrap_or_default(),
                );
            }
        }
        let total = advance.unwrap_or(pen);
        line.advance = total;
        line.offset = offset;
        line.align_width = aligned_box.map(f32::to_bits);
        line.measured.size.0 = super::logical_measure_width(total, scale);
        line.fits(style, width).then_some(line)
    }

    pub(super) fn equivalent_digits(
        &mut self,
        key: super::LayoutKey,
        text: &str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<bool> {
        if style.direction == TextDirection::Rtl
            || !style.font_features.is_empty()
            || !style.font_variations.is_empty()
            || style.letter_spacing != 0.
            || style.word_spacing != 0.
        {
            return None;
        }
        let seen = repertoire(text)?;
        if seen & DIGITS == 0 {
            return None;
        }
        let mut profile_style = style;
        profile_style.alignment = Alignment::Start;
        self.profile(key, seen, profile_style, scale, text.starts_with(' '))
            .map(|p| p.uniform_digits)
    }

    fn profile(
        &mut self,
        key: super::LayoutKey,
        repertoire: u128,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        leading: bool,
    ) -> Option<&NumericGlyphs> {
        if self.numeric_profiles.budget == 0 {
            return None;
        }
        // All digit-bearing requests prove all ten digits, including failures.
        let request = if repertoire & DIGITS != 0 {
            repertoire | DIGITS
        } else {
            repertoire
        };
        let repertoire = repertoire | DIGITS;
        let index = self.numeric_profiles.entries.iter().position(|profile| {
            // A failed proof for a larger alphabet says nothing about its subsets.
            (matches!(profile.data, ProfileData::Unavailable)
                || profile.repertoire == request
                || (!matches!(profile.data, ProfileData::Rejected)
                    && profile.repertoire & repertoire == repertoire))
                && profile.scale == scale
                && profile.style.font_size == Length::Px(style.font_size)
                && profile.style.resolved(style.font_size) == style
        });
        // A hot profile already has the correct recency. Do not move its
        // glyph table or clone a normalized style on a counter hit.
        if index == Some(0)
            && let Some(profile) = self.numeric_profiles.entries.front()
        {
            match &profile.data {
                ProfileData::Unavailable | ProfileData::Rejected => return None,
                ProfileData::Ready(glyphs) if !leading || glyphs.leading_space.is_some() => {
                    return self.numeric_profiles.ready(leading);
                }
                _ => {}
            }
        }
        let cached = index.and_then(|index| self.numeric_profiles.entries.remove(index));
        let cached = cached.filter(|profile| {
            !matches!(profile.data, ProfileData::Monospaced) || request & DIGITS == 0
        });
        let promote = cached.is_some();
        let mut profile = match cached {
            Some(profile) => profile,
            None => {
                let (repertoire, data) = self
                    .probe_numeric(key, request, style, scale)
                    .unwrap_or((request, ProfileData::Rejected));
                Profile {
                    style: style.to_cached(),
                    repertoire,
                    scale,
                    data,
                }
            }
        };
        if leading
            && let ProfileData::Ready(glyphs) = &mut profile.data
            && (!glyphs.monospaced || request & DIGITS != 0)
            && glyphs.leading_space.is_none()
        {
            glyphs.leading_space = Some(self.check_leading_space(key, style, scale, glyphs));
        }
        if promote {
            // A leading-space proof is inline. Recency changes never grow a profile.
            self.numeric_profiles.entries.push_front(profile);
        } else {
            self.numeric_profiles.admit(profile)?;
        }
        self.numeric_profiles.ready(leading)
    }

    // The alphabet sample measures an interior space. Verify once that a
    // leading neutral resolves to the same run, metrics and advance.
    fn check_leading_space(
        &mut self,
        key: super::LayoutKey,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        profile: &NumericGlyphs,
    ) -> bool {
        let mut layout = std::mem::take(&mut self.probe_layout);
        self.record_reshape(key);
        self.build(&mut layout, " 0", None, None, style, scale);
        layout.break_all_lines(None);
        let valid = layout.get(0).is_some_and(|line| {
            let mut items = line.items();
            let Some(PositionedLayoutItem::GlyphRun(run)) = items.next() else {
                return false;
            };
            let Some(instance) = self.instances.get(profile.key.font_id as usize) else {
                return false;
            };
            let face = &instance.face;
            layout.len() == 1
                && !layout.is_rtl()
                && layout.height() / scale == profile.line.height
                && items.next().is_none()
                && run.offset() == 0.
                && run.baseline() == profile.baseline
                && run.run().font().data.id() == face.data.id()
                && run.run().font().index == face.index
                && run
                    .glyphs()
                    .eq([profile.table[b' ' as usize], profile.table[b'0' as usize]])
        });
        self.probe_layout = layout;
        valid
    }

    fn probe_numeric(
        &mut self,
        key: super::LayoutKey,
        repertoire: u128,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> Option<(u128, ProfileData)> {
        #[cfg(test)]
        {
            self.numeric_profiles.probes += 1;
        }
        let Some((primary, _)) = self.primary_family(style) else {
            return Some((0, ProfileData::Unavailable));
        };
        let Ok(face) = FontRef::from_index(primary.blob.as_ref(), primary.index) else {
            return Some((0, ProfileData::Unavailable));
        };
        let variation_settings = super::shaping_variations(style.font_variations, style.font_size);
        let synth_variations = primary.synthesis.variation_settings();
        let location = face.axes().location(
            synth_variations
                .map(|(tag, value)| (skrifa::Tag::new(&tag.to_bytes()), value))
                .chain(
                    variation_settings
                        .iter()
                        .map(|setting| (skrifa::Tag::new(&setting.tag.to_bytes()), setting.value)),
                ),
        );
        let coords = LocationRef::new(location.coords());
        let cmap = face.charmap();
        let needs_digits = repertoire & DIGITS != 0;
        let repertoire = repertoire | DIGITS;
        let mut chars = SmallVec::<[char; 100]>::new();
        let mut ids = SmallVec::<[u16; 100]>::new();
        let mut mask = 0;
        // Amortize one proof over a whole face. If it contains ligatures or
        // marks, retry just the requested alphabet before conceding to Parley.
        let proof = [!(1u128 << 96), repertoire]
            .into_iter()
            .find_map(|wanted| {
                if wanted & repertoire != repertoire {
                    return None;
                }
                mask = 0;
                chars.clear();
                ids.clear();
                for ch in ('0'..='9')
                    .chain((' '..='~').filter(|c| !c.is_ascii_digit()))
                    .chain(EXTRAS)
                {
                    let bit = 1u128 << code(ch)?;
                    if wanted & bit != 0
                        && let Some(id) = cmap.map(ch)
                        && id.to_u32() != 0
                    {
                        ids.push(u16::try_from(id.to_u32()).ok()?);
                        chars.push(ch);
                        mask |= bit;
                    }
                }
                if mask & repertoire != repertoire {
                    return None;
                }
                font_proof::prove(&face, coords, &ids, style.tabular_nums)
            })?;
        // Defer the sample until the first counter. Plain labels already
        // need their own Parley shape and must not pin an unissued font.
        if proof.monospaced && !needs_digits {
            return Some((mask, ProfileData::Monospaced));
        }
        // Digit separators isolate every base advance and every reachable
        // XAdvance pair. This samples Parley's actual feature selection and
        // font-unit scaling in a single shaping pass, without adding floats.
        let mut sample = String::new();
        for &ch in &chars {
            sample.extend([ch, '0']);
        }
        for &(i, j) in &proof.pairs {
            sample.extend([chars[i], chars[j], '0']);
        }
        let text = sample.as_str();
        let mut layout = std::mem::take(&mut self.probe_layout);
        self.record_reshape(key);
        self.build(&mut layout, text, None, None, style, scale);
        layout.break_all_lines(None);
        let glyphs = self.numeric_glyphs(
            &layout,
            text,
            style,
            &primary,
            coords,
            (&chars, &ids, proof),
        );
        self.probe_layout = layout;
        Some((mask, ProfileData::Ready(glyphs?)))
    }

    fn numeric_glyphs(
        &mut self,
        layout: &TextLayout,
        text: &str,
        style: ResolvedTextStyle<'_>,
        primary: &QueryFont,
        coords: LocationRef<'_>,
        (chars, ids, proof): (&[char], &[u16], font_proof::Proof),
    ) -> Option<NumericGlyphs> {
        let scale = layout.scale();

        let line = layout.get(0)?;
        let mut items = line.items();
        let PositionedLayoutItem::GlyphRun(run) = items.next()? else {
            return None;
        };
        let font = run.run().font();
        let proved_coords = coords.coords();
        let shaped_coords = run.run().normalized_coords();
        let coords_match = (0..proved_coords.len().max(shaped_coords.len())).all(|i| {
            proved_coords.get(i).map_or(0_i16, |c| c.to_bits())
                == shaped_coords.get(i).map_or(0_i16, |c| c.to_bits())
        });
        if layout.len() != 1
            || layout.is_rtl()
            || items.next().is_some()
            || run.offset() != 0.0
            || font.data.id() != primary.blob.id()
            || font.index != primary.index
            || !coords_match
        {
            return None;
        }
        let mut table = Box::new([Glyph::default(); 128]);
        let mut pairs = FxHashMap::default();
        let mut glyphs = run.glyphs();
        let mut clusters = run.run().clusters();
        let mut input = text.char_indices();
        let mut read = |index: usize| {
            let (start, ch) = input.next()?;
            let cluster = clusters.next()?;
            let glyph = glyphs.next()?;
            if ch != chars[index]
                || cluster.text_range() != (start..start + ch.len_utf8())
                || glyph.id != u32::from(ids[index])
                || glyph.advance != cluster.advance()
                || !glyph.advance.is_finite()
                || glyph.advance <= 0.
                || glyph.x != 0.
                || glyph.y != 0.
            {
                return None;
            }
            Some(glyph)
        };
        for (i, &ch) in chars.iter().enumerate() {
            table[code(ch)? as usize] = read(i)?;
            if read(0)? != table[b'0' as usize] {
                return None;
            }
        }
        for (i, j) in proof.pairs {
            let pair = (code(chars[i])?, code(chars[j])?);
            let glyph = read(i)?;
            if read(j)? != table[pair.1 as usize] || read(0)? != table[b'0' as usize] {
                return None;
            }
            pairs.insert(pair, glyph.advance);
        }
        if glyphs.next().is_some() || clusters.next().is_some() || input.next().is_some() {
            return None;
        }
        let uniform_digits = proof.uniform_digits
            && table[b'0' as usize..=b'9' as usize]
                .iter()
                .all(|g| g.advance == table[b'0' as usize].advance);
        if style.tabular_nums && !uniform_digits {
            return None;
        }
        let mut excluded = Vec::with_capacity(proof.excluded.len());
        for (i, j) in proof.excluded {
            excluded.push((code(chars[i])?, code(chars[j])?));
        }
        excluded.sort_unstable();
        let key = GlyphKey {
            font_id: self.intern(run.run()),
            glyph_id: 0,
            size_px_q4: (run.run().font_size() * 16.0).round() as u16,
        };
        let baseline = run.baseline();
        let trim = self.cap_trim(layout, text, style, Default::default());
        let block = text_block(layout, 1, trim);
        Some(NumericGlyphs {
            key,
            monospaced: proof.monospaced,
            leading_space: None,
            excluded,
            table,
            pairs,
            uniform_digits,
            baseline,
            line: NumericLine {
                scale,
                advance: 0.0,
                offset: 0.0,
                align_width: None,
                height: layout.height() / scale,
                trim,
                measured: MeasuredText {
                    lines: 1,
                    size: (0.0, block.height),
                    first_line: Some(FirstLine {
                        baseline: baseline / scale,
                        block,
                    }),
                },
            },
        })
    }
}

impl NumericProfiles {
    pub(super) fn new(budget: usize) -> Self {
        // Keep small node LRUs intact until the partition can hold a glyph
        // table plus its style and a useful set of pair adjustments.
        const MINIMUM: usize = 4 * 1024;
        Self {
            entries: VecDeque::new(),
            budget: if budget < MINIMUM { 0 } else { budget },
            #[cfg(test)]
            probes: 0,
        }
    }

    pub(super) fn budget(&self) -> usize {
        self.budget
    }

    pub(super) fn used_bytes(&self) -> usize {
        self.entries.capacity() * size_of::<Profile>()
            + self.entries.iter().map(Profile::heap_bytes).sum::<usize>()
    }

    fn admit(&mut self, profile: Profile) -> Option<()> {
        let bytes = profile.heap_bytes();
        let slot = size_of::<Profile>();
        if bytes + slot > self.budget {
            return None;
        }
        // Evict by live cost first. Unused slots from lightweight proofs
        // must not prevent a counter from upgrading to a glyph table.
        let mut heap = bytes + self.entries.iter().map(Profile::heap_bytes).sum::<usize>();
        while self.entries.len() == MAX_PROFILES
            || heap + (self.entries.len() + 1) * slot > self.budget
        {
            heap -= self.entries.pop_back()?.heap_bytes();
        }
        if heap + self.entries.capacity() * slot > self.budget {
            self.entries.shrink_to(self.entries.len() + 1);
        }
        self.entries.reserve_exact(1);
        if heap + self.entries.capacity() * slot > self.budget {
            return None;
        }
        self.entries.push_front(profile);
        debug_assert!(self.used_bytes() <= self.budget);
        Some(())
    }

    fn ready(&self, leading: bool) -> Option<&NumericGlyphs> {
        match &self.entries.front()?.data {
            ProfileData::Ready(glyphs) if !leading || glyphs.leading_space == Some(true) => {
                Some(glyphs)
            }
            _ => None,
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries = VecDeque::new();
    }
}

const EXTRAS: [char; 4] = ['—', '×', '•', '±'];
fn code(ch: char) -> Option<u8> {
    if (' '..='~').contains(&ch) {
        Some(ch as u8)
    } else {
        EXTRAS.iter().position(|&c| c == ch).map(|i| i as u8 + 1)
    }
}
fn repertoire(text: &str) -> Option<u128> {
    let mut mask = 0;
    if text.is_ascii() {
        for byte in text.bytes() {
            if !(b' '..=b'~').contains(&byte) {
                return None;
            }
            mask |= 1 << byte;
        }
    } else {
        for ch in text.chars() {
            mask |= 1 << code(ch)?;
        }
    }
    Some(mask)
}

#[test]
fn monospaced_labels_reuse_one_profile_without_evicting_counters() {
    use crate::{NodeKind, NodeStyle, UiTree, text::TextLayoutCache};
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut tree = UiTree::new();
    let key = (
        tree.id(),
        tree.spawn(NodeKind::Text("".into()), NodeStyle::default()),
    );
    let style = TextStyle::default().with(|s| s.font_family = "Ahem".into());
    let mut glyphs = Vec::new();
    let mut prepare = |text, size| {
        cache.shaper.prepare_numeric(
            key,
            text,
            style.resolved(size),
            1.,
            (AvailableSpace::MaxContent, false),
            &mut glyphs,
        )
    };
    assert!(prepare("42", 14.).is_some());
    for label in [
        "Alpha", "Beta", "Gamma", "Delta", "Orange", "Yellow", "Blue", "Grey", "Green", "Black",
    ] {
        assert!(prepare(label, 16.).is_none());
    }
    assert!(prepare("1234", 16.).is_some());
    assert!(prepare("    Mesh  /  Object 42", 16.).is_some());
    assert!(prepare("  P00   42", 16.).is_some());
    let profiles = &cache.shaper.numeric_profiles.entries;
    assert_eq!(profiles.len(), 2);
    assert!(
        profiles
            .iter()
            .all(|p| matches!(&p.data, ProfileData::Ready(g) if g.monospaced))
    );
    assert_eq!(profiles[1].style.font_size, Length::Px(14.));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NodeKind, NodeStyle, UiTree,
        text::{FontSet, TextLayoutCache},
    };

    fn key() -> super::super::LayoutKey {
        let mut tree = UiTree::new();
        (
            tree.id(),
            tree.spawn(NodeKind::Text("".into()), NodeStyle::default()),
        )
    }

    #[test]
    fn small_budgets_skip_even_negative_proofs_and_match_ordinary_shaping() {
        let key = key();
        let style = TextStyle::default();
        let style = style.resolved(14.);
        let mut reference = TextLayoutCache::new();
        reference.register_font_bytes(ttf_noto_sans::REGULAR);
        for budget in [0, 1, 2047, 16 * 2047, 64 * 1024 - 1] {
            let mut cache = TextLayoutCache::with_budget(budget);
            assert_eq!(cache.shaper.equivalent_digits(key, "42", style, 1.), None);
            cache.register_font_bytes(ttf_noto_sans::REGULAR);
            for label in ["42", "AV 42", "0123456789"] {
                let expected = reference.shape(
                    key,
                    label.into(),
                    style,
                    (None, 1.),
                    super::super::TextPresentation::default(),
                    (super::super::ShapePurpose::Display, true),
                );
                assert_eq!(
                    cache.shape_glyph_runs(key, label, style, None, 1.),
                    expected.glyphs
                );
            }
            let profiles = &cache.shaper.numeric_profiles;
            assert_eq!(
                (profiles.probes, profiles.used_bytes(), profiles.budget()),
                (0, 0, 0)
            );
        }
    }

    #[test]
    fn monospaced_history_leaves_room_for_a_ready_counter() {
        let mut cache = TextLayoutCache::with_budget(64 * 1024);
        cache.register_font_bytes(font_test_data::AHEM);
        let style = TextStyle::default().with(|s| s.font_family = "Ahem".into());
        let key = key();
        let mut glyphs = Vec::new();
        let mut prepare = |cache: &mut TextLayoutCache, label: &str, size| {
            cache.shaper.prepare_numeric(
                key,
                label,
                style.resolved(size),
                1.,
                (AvailableSpace::MaxContent, false),
                &mut glyphs,
            )
        };
        for size in 10..18 {
            assert!(prepare(&mut cache, "Label", size as f32).is_none());
        }
        let profiles = &cache.shaper.numeric_profiles;
        assert_eq!(profiles.budget(), 4096);
        assert!(
            profiles.entries.capacity() * size_of::<Profile>() + size_of::<[Glyph; 128]>()
                > profiles.budget()
        );
        assert!(
            profiles
                .entries
                .iter()
                .all(|p| matches!(p.data, ProfileData::Monospaced))
        );
        assert!(
            profiles
                .entries
                .iter()
                .any(|p| p.style.font_size == Length::Px(14.))
        );
        assert!(prepare(&mut cache, "42", 14.).is_some());
        let profiles = &cache.shaper.numeric_profiles;
        assert!(matches!(profiles.entries[0].data, ProfileData::Ready(_)));
        assert!(profiles.used_bytes() <= profiles.budget());
        let probes = profiles.probes;
        let counts = allocation_counter::measure(|| {
            for label in ["43", "44", "45"] {
                assert!(prepare(&mut cache, label, 14.).is_some());
            }
        });
        assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
        assert_eq!(cache.shaper.numeric_profiles.probes, probes);
    }

    #[test]
    fn numeric_style_charges_each_heap_string_at_its_own_alignment() {
        use std::alloc::Layout;
        for (family, locale) in [(3, 2), (25, 2), (3, 29), (25, 29)] {
            let style = TextStyle::default().with(|s| {
                s.font_family = "f".repeat(family).into();
                s.locale = Some("x".repeat(locale).into());
            });
            let arc = Layout::new::<[usize; 2]>();
            let string = |len| {
                if len < 24 {
                    0
                } else {
                    arc.extend(Layout::array::<u8>(len).unwrap())
                        .unwrap()
                        .0
                        .pad_to_align()
                        .size()
                }
            };
            let heap = string(family) + string(locale);
            assert_eq!(
                super::super::measured::style_bytes(&style),
                size_of::<TextStyle>() + arc.size() + heap
            );
            let candidate = || Profile {
                style: style.clone(),
                repertoire: DIGITS,
                scale: 1.,
                data: ProfileData::Unavailable,
            };
            let exact = size_of::<Profile>() + heap;
            // Isolate the admission boundary below the public minimum partition.
            let mut profiles = NumericProfiles::new(4096);
            profiles.budget = exact - 1;
            assert_eq!(profiles.admit(candidate()), None);
            profiles.budget = exact;
            assert_eq!(profiles.admit(candidate()), Some(()));
            assert_eq!(profiles.used_bytes(), exact);
        }
    }

    #[test]
    fn numeric_budget_evicts_lru_and_releases_profiles_on_font_changes() {
        let key = key();
        let mut cache = TextLayoutCache::with_budget(2 * 1024 * 1024);
        let style = TextStyle::default().with(|s| s.font_family = "Ahem".into());
        let mut glyphs = Vec::new();
        let mut probe = |cache: &mut TextLayoutCache, size| {
            cache.shaper.prepare_numeric(
                key,
                "42",
                style.resolved(size),
                1.,
                (AvailableSpace::MaxContent, false),
                &mut glyphs,
            )
        };
        assert!(probe(&mut cache, 12.).is_none());
        assert!(cache.shaper.numeric_profiles.used_bytes() > 0);
        let set = cache.mount_font_set(FontSet::new().with_bytes(font_test_data::AHEM));
        assert_eq!(cache.shaper.numeric_profiles.used_bytes(), 0);
        for size in [10., 11., 12., 13., 14., 15., 16., 17., 10., 18.] {
            assert!(probe(&mut cache, size).is_some());
            let profiles = &cache.shaper.numeric_profiles;
            assert!(profiles.used_bytes() <= profiles.budget());
            assert_eq!(profiles.budget(), 64 * 1024);
        }
        let profiles = &cache.shaper.numeric_profiles;
        assert_eq!(profiles.entries.len(), MAX_PROFILES);
        assert_eq!(profiles.entries[1].style.font_size, Length::Px(10.));
        assert!(
            !profiles
                .entries
                .iter()
                .any(|p| p.style.font_size == Length::Px(11.))
        );
        assert!(cache.replace_font_set(set, FontSet::new().with_bytes(font_test_data::AHEM)));
        assert_eq!(cache.shaper.numeric_profiles.used_bytes(), 0);
        assert!(probe(&mut cache, 10.).is_some());
        cache.clear();
        assert_eq!(cache.shaper.numeric_profiles.used_bytes(), 0);

        // A 4 KiB partition holds exactly one Ahem table even below the count cap.
        let mut small = TextLayoutCache::with_budget(64 * 1024);
        small.register_font_bytes(font_test_data::AHEM);
        for size in [10., 11., 10.] {
            assert!(probe(&mut small, size).is_some());
            let profiles = &small.shaper.numeric_profiles;
            assert_eq!(profiles.budget(), 4096);
            assert!(profiles.used_bytes() <= profiles.budget());
            assert_eq!(profiles.entries.len(), 1);
            assert_eq!(profiles.entries[0].style.font_size, Length::Px(size));
        }
    }

    #[test]
    fn pair_tables_exclusions_and_styles_share_the_numeric_partition() {
        let key = key();
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let style =
            TextStyle::default().with(|s| s.font_family = "Noto Sans, sans-serif, generic".into());
        let mut glyphs = Vec::new();
        let mut prepare = |label: &str| {
            assert!(
                cache
                    .shaper
                    .prepare_numeric(
                        key,
                        label,
                        style.resolved(14.),
                        1.,
                        (AvailableSpace::MaxContent, false),
                        &mut glyphs
                    )
                    .is_some()
            );
        };
        prepare("AV 1234");
        let counts = allocation_counter::measure(|| {
            for label in ["AV 5678", "AV 9012", "AV 1234"] {
                prepare(label);
            }
        });
        assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
        let mut profile = cache.shaper.numeric_profiles.entries.pop_front().unwrap();
        let ProfileData::Ready(data) = &mut profile.data else {
            unreachable!()
        };
        assert!(!data.pairs.is_empty());
        data.excluded.reserve(1024);
        let minimum = size_of::<Profile>()
            + size_of::<[Glyph; 128]>()
            + data.pairs.capacity() * size_of::<((u8, u8), f32)>()
            + data.excluded.capacity() * size_of::<(u8, u8)>()
            + profile.style.font_family.len();
        let exact = size_of::<Profile>() + profile.heap_bytes();
        assert!(exact >= minimum);
        let mut small = NumericProfiles::new(exact - 1);
        assert_eq!(small.admit(profile), None);
        assert_eq!(small.used_bytes(), 0);
    }

    #[test]
    fn numeric_profiles_match_parley_for_end_center_alignment_and_variable_fonts() {
        use crate::text::FontWeight;

        let inter = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/InterVariable-subset.ttf"
        ))
        .unwrap();

        let check_font = |name: &str,
                          bytes: &[u8],
                          weights: &[FontWeight],
                          samples: &[&str],
                          expect_ready: bool| {
            let mut actual = TextLayoutCache::new();
            let mut oracle = TextLayoutCache::new();
            for cache in [&mut actual, &mut oracle] {
                assert!(cache.register_font_bytes(bytes) >= 1, "{name}");
            }
            let mut tree = UiTree::new();
            let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
            let key = (tree.id(), id);

            for &weight in weights {
                for alignment in [
                    Alignment::Start,
                    Alignment::End,
                    Alignment::Right,
                    Alignment::Center,
                ] {
                    let style = TextStyle::default().with(|s| {
                        s.alignment = alignment;
                        s.font_weight = weight;
                    });
                    for scale in [1.0, 1.25] {
                        let resolved = style.resolved(14.0);
                        for &text in samples {
                            for width in [
                                None,
                                Some(120.0),
                                Some(200.0),
                                Some(40.0),
                                Some(f32::MAX),
                                Some(f32::INFINITY),
                            ] {
                                let a = actual.shape(
                                    key,
                                    text.into(),
                                    resolved,
                                    (width, scale),
                                    super::super::TextPresentation::default(),
                                    (super::super::ShapePurpose::Display, false),
                                );
                                let b = oracle.shape(
                                    key,
                                    text.into(),
                                    resolved,
                                    (width, scale),
                                    super::super::TextPresentation::default(),
                                    (super::super::ShapePurpose::Display, true),
                                );
                                assert_eq!(
                                    a.glyphs.len(),
                                    b.glyphs.len(),
                                    "{name} {weight:?} {alignment:?} {scale} {width:?} {text:?}"
                                );
                                for (ga, gb) in a.glyphs.iter().zip(&b.glyphs) {
                                    assert_eq!(ga.key, gb.key);
                                    assert!(
                                        (ga.x - gb.x).abs() <= 1e-4 && (ga.y - gb.y).abs() <= 1e-4,
                                        "{name} {weight:?} {alignment:?} {scale} {width:?} {text:?}: {ga:?} vs {gb:?}"
                                    );
                                }
                                if let Some(w) = width
                                    && let Some(line) = a.numeric
                                    && line.fits(resolved, AvailableSpace::Definite(w))
                                {
                                    let expected_w = super::super::logical_measure_width(
                                        b.layout.width(),
                                        scale,
                                    );
                                    assert!(
                                        (line.measured.size.0 - expected_w).abs() <= 1e-4,
                                        "{name} {text:?}: {} vs {expected_w}",
                                        line.measured.size.0
                                    );
                                    assert_eq!(
                                        line.height.to_bits(),
                                        b.height().to_bits(),
                                        "{name} {text:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
            let has_ready = actual
                .shaper
                .numeric_profiles
                .entries
                .iter()
                .any(|p| matches!(p.data, ProfileData::Ready(_)));
            assert_eq!(
                has_ready, expect_ready,
                "{name}: expected Ready NumericProfile == {expect_ready}"
            );
        };

        check_font(
            "Noto Sans",
            ttf_noto_sans::REGULAR,
            &[FontWeight::NORMAL],
            &["42", "$4,998.97", "#10200", "98.5%", "1,234"],
            true,
        );
        // Raw InterVariable-subset has proportional GPOS kerning on ('0', '7') / ('7', '0'),
        // so font_proof must conservatively reject it while keeping exact Parley parity.
        check_font(
            "InterVariable-subset (with digit kerning)",
            &inter,
            &[FontWeight::NORMAL, FontWeight::SEMI_BOLD, FontWeight::BOLD],
            &["0", "42", "07", "70", "10200", "9876543210"],
            false,
        );
        // Keep the real fvar/HVAR/avar/gvar/MVAR/GDEF v1.3 tables intact while hiding GPOS
        // digit kerning to verify variable-font coordinate proving across weights.
        let mut inter_no_gpos = inter.clone();
        let num_tables = u16::from_be_bytes([inter_no_gpos[4], inter_no_gpos[5]]) as usize;
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            if &inter_no_gpos[rec..rec + 4] == b"GPOS" {
                inter_no_gpos[rec..rec + 4].copy_from_slice(b"XXXX");
                break;
            }
        }
        check_font(
            "InterVariable-subset (fvar/HVAR)",
            &inter_no_gpos,
            &[FontWeight::NORMAL, FontWeight::SEMI_BOLD, FontWeight::BOLD],
            &["0", "42", "10200", "9876543210"],
            true,
        );
        #[cfg(windows)]
        if let Some(windows) = std::env::var_os("WINDIR")
            && let Ok(bytes) = std::fs::read(
                std::path::Path::new(&windows)
                    .join("Fonts")
                    .join("SegUIVar.ttf"),
            )
        {
            check_font(
                "SegUIVar",
                &bytes,
                &[FontWeight::NORMAL, FontWeight::BOLD],
                &["42", "$4,998.97", "#10200", "98.5%"],
                true,
            );
        }
    }

    #[test]
    fn variable_font_mismatched_normalized_coords_falls_back_to_parley() {
        use parley::fontique::{FontInfoOverride, UnicodeRangeSet};
        use std::sync::Arc;

        // Strip GPOS from InterVariable-subset so font_proof itself passes, leaving
        // normalized_coords verification as the sole guard against mismatched axes.
        let mut bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/InterVariable-subset.ttf"
        ))
        .unwrap();
        let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            if &bytes[rec..rec + 4] == b"GPOS" {
                bytes[rec..rec + 4].copy_from_slice(b"XXXX");
                break;
            }
        }
        let shared_blob = super::super::Blob::new(Arc::new(bytes));
        let space_only = UnicodeRangeSet::new(std::iter::once(u32::from(' ')..=u32::from(' ')));
        let bold_axes = [(skrifa::Tag::new(b"wght"), 700.0)];

        let setup = |cache: &mut TextLayoutCache| {
            // Primary family covers only space at default weight; fallback family shares
            // the exact same Blob + face index with a different wght axis override.
            cache.font_collection_mut().register_fonts(
                shared_blob.clone(),
                Some(FontInfoOverride {
                    family_name: Some("PrimaryVar"),
                    unicode_range: Some(&space_only),
                    ..Default::default()
                }),
            );
            cache.font_collection_mut().register_fonts(
                shared_blob.clone(),
                Some(FontInfoOverride {
                    family_name: Some("FallbackVar"),
                    axes: Some(&bold_axes),
                    ..Default::default()
                }),
            );
        };
        let mut actual = TextLayoutCache::new();
        let mut oracle = TextLayoutCache::new();
        setup(&mut actual);
        setup(&mut oracle);

        let style = TextStyle::default().with(|s| s.font_family = "PrimaryVar, FallbackVar".into());
        let resolved = style.resolved(14.0);
        let key = key();
        for text in ["42", "10200", "9876543210"] {
            let a = actual.shape(
                key,
                text.into(),
                resolved,
                (Some(160.0), 1.0),
                super::super::TextPresentation::default(),
                (super::super::ShapePurpose::Display, false),
            );
            let b = oracle.shape(
                key,
                text.into(),
                resolved,
                (Some(160.0), 1.0),
                super::super::TextPresentation::default(),
                (super::super::ShapePurpose::Display, true),
            );
            assert!(
                a.numeric.is_none(),
                "mismatched normalized_coords on shared Blob must reject NumericProfile"
            );
            assert_eq!(a.glyphs, b.glyphs, "{text:?}");
        }
    }
}
