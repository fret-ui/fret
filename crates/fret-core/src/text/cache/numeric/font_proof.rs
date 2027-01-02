//! Prove a static alphabet with independent digits and horizontal pair advances.

use skrifa::{
    FontRef, GlyphId, MetadataProvider, Tag,
    instance::{LocationRef, Size},
};

#[derive(Default)]
pub(super) struct Proof {
    pub uniform_digits: bool,
    pub monospaced: bool,
    pub pairs: Vec<(usize, usize)>,
    // Legacy kerning may move both glyphs. Never synthesize a line that
    // contains one of these pairs, even when GPOS would take precedence.
    pub excluded: Vec<(usize, usize)>,
}

pub(super) fn prove(
    font: &FontRef<'_>,
    coords: LocationRef<'_>,
    ids: &[u16],
    tabular_nums: bool,
) -> Option<Proof> {
    let table = |tag: [u8; 4]| font.table_data(Tag::new(&tag)).map(|data| data.as_bytes());
    if [*b"mort", *b"morx", *b"kerx", *b"DMAP", *b"trak"]
        .into_iter()
        .any(|tag| table(tag).is_some())
    {
        return None;
    }
    if let Some(gdef) = table(*b"GDEF").map(Table) {
        if gdef.u16(0)? != 1 {
            return None;
        }
        if gdef.u16(4)? != 0 {
            let classes = gdef.at(4)?;
            for &id in ids {
                if class(classes, id)? == 3 {
                    return None;
                }
            }
        }
    }
    if let Some(gsub) = table(*b"GSUB") {
        for (kind, data, _) in subtables(gsub, 7, tabular_nums, coords)? {
            match kind {
                4 => ligatures_miss(data, ids)?,
                5 | 6 if data.u16(0)? == 3 => context_misses(data, kind == 6, ids)?,
                1..=6 | 8 => coverage_misses(data.at(2)?, ids)?,
                _ => return None,
            }
        }
    }
    let has_fvar = table(*b"fvar").is_some();
    let (uniform_digits, all_same_advance) = if has_fvar {
        let metrics = font.glyph_metrics(Size::unscaled(), coords);
        let advance = |id: u16| {
            metrics
                .advance_width(GlyphId::from(u32::from(id)))
                .filter(|w| w.is_finite() && *w > 0.0)
        };
        let first = advance(ids[0])?;
        (
            ids[..10].iter().all(|&id| advance(id) == Some(first)),
            ids.iter().all(|&id| advance(id) == Some(first)),
        )
    } else {
        let count = Table(table(*b"hhea")?).count(34)?.checked_sub(1)?;
        let hmtx = Table(table(*b"hmtx")?);
        let advance = |id: u16| hmtx.u16(usize::from(id).min(count) * 4);
        let first = advance(ids[0])?;
        (
            first > 0 && ids[..10].iter().all(|&id| advance(id) == Some(first)),
            first > 0 && ids.iter().all(|&id| advance(id) == Some(first)),
        )
    };
    let mut proof = Proof {
        uniform_digits,
        ..Proof::default()
    };
    if let Some(kern) = table(*b"kern") {
        visit_kern_pairs(Table(kern), ids, |left, right| proof.exclude(left, right))?;
    }
    if let Some(gpos) = table(*b"GPOS") {
        for (kind, data, flags) in subtables(gpos, 9, tabular_nums, coords)? {
            match kind {
                // IgnoreMarks cannot skip over a member of the proven alphabet.
                2 if flags & !8 == 0 => pair_positions(data, ids, &mut proof)?,
                7 | 8 if data.u16(0)? == 3 => context_misses(data, kind == 8, ids)?,
                1..=8 => coverage_misses(data.at(2)?, ids)?,
                _ => return None,
            }
        }
    }
    proof.compact_pairs()?;
    proof.monospaced = proof.excluded.is_empty() && proof.pairs.is_empty() && all_same_advance;
    Some(proof)
}

impl Proof {
    fn exclude(&mut self, left: usize, right: usize) -> Option<()> {
        // Every probe uses '0' as a separator. No adjustment may cross it.
        if left == 0 || right == 0 {
            return None;
        }
        if left < 10 || right < 10 {
            self.uniform_digits = false;
        }
        if self.excluded.len() == 4096 {
            self.compact_pairs()?;
        }
        self.excluded.push((left, right));
        Some(())
    }

    fn compact_pairs(&mut self) -> Option<()> {
        for pairs in [&mut self.pairs, &mut self.excluded] {
            pairs.sort_unstable();
            pairs.dedup();
        }
        self.pairs
            .retain(|p| self.excluded.binary_search(p).is_err());
        (self.pairs.len() + self.excluded.len() <= 2048).then_some(())
    }
}

fn visit_kern_pairs(
    table: Table<'_>,
    ids: &[u16],
    mut visit: impl FnMut(usize, usize) -> Option<()>,
) -> Option<()> {
    // The OpenType version 0 table stores explicit pairs in format 0. Other
    // versions and formats can contain state machines or class adjustments.
    if table.u16(0)? != 0 {
        return None;
    }
    let mut offset = 4;
    for _ in 0..table.count(2)? {
        let length = table.count(offset + 2)?;
        if length < 14 {
            return None;
        }
        let pairs = Table(table.0.get(offset..offset.checked_add(length)?)?);
        if pairs.u16(0)? != 0 || pairs.u16(4)? & !0xf != 0 {
            return None;
        }
        for index in 0..pairs.count(6)? {
            let at = 14 + index * 6;
            let (left, right, adjustment) =
                (pairs.u16(at)?, pairs.u16(at + 2)?, pairs.u16(at + 4)?);
            if adjustment != 0 && ids.contains(&left) && ids.contains(&right) {
                for (i, _) in ids.iter().enumerate().filter(|&(_, g)| *g == left) {
                    for (j, _) in ids.iter().enumerate().filter(|&(_, g)| *g == right) {
                        visit(i, j)?;
                    }
                }
            }
        }
        offset += length;
    }
    Some(())
}

#[derive(Clone, Copy)]
struct Table<'a>(&'a [u8]);

impl<'a> Table<'a> {
    fn u16(self, at: usize) -> Option<u16> {
        Some(u16::from_be_bytes(
            self.0.get(at..at.checked_add(2)?)?.try_into().ok()?,
        ))
    }

    fn u32(self, at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(
            self.0.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    }

    fn count(self, at: usize) -> Option<usize> {
        usize::from(self.u16(at)?).into()
    }

    fn at(self, at: usize) -> Option<Self> {
        self.after(at, 1)
    }

    // Required offsets must point past their containing header and records.
    fn after(self, at: usize, header: usize) -> Option<Self> {
        let offset = self.count(at)?;
        (offset >= header).then_some(())?;
        self.0.get(offset..).map(Self)
    }

    fn extension(self) -> Option<(u16, Self)> {
        if self.u16(0)? != 1 {
            return None;
        }
        let start = u32::from_be_bytes(self.0.get(4..8)?.try_into().ok()?) as usize;
        Some((self.u16(2)?, Self(self.0.get(start..)?)))
    }
}

// HarfRust's common, horizontal and direction-specific defaults for LTR.
// Automatic fractions require U+2044, outside the proven alphabet. Fret can
// request tnum even when the explicit font feature list is empty.
fn enabled(tag: &[u8], tabular_nums: bool) -> bool {
    matches!(
        tag,
        b"abvm"
            | b"blwm"
            | b"calt"
            | b"ccmp"
            | b"clig"
            | b"curs"
            | b"dist"
            | b"kern"
            | b"liga"
            | b"locl"
            | b"mark"
            | b"mkmk"
            | b"rclt"
            | b"rlig"
            | b"ltra"
            | b"ltrm"
            | b"rvrn"
            | b"rand"
            | b"trak"
            | b"Harf"
            | b"HARF"
            | b"Buzz"
            | b"BUZZ"
    ) || (tabular_nums && tag == b"tnum")
}

fn required_features(scripts: Table<'_>, count: usize) -> Option<Vec<bool>> {
    let mut required = vec![false; count];
    let script_count = scripts.count(0)?;
    for i in 0..script_count {
        let script = scripts.after(6 + i * 6, 2 + script_count * 6)?;
        let languages = script.count(2)?;
        let default = (script.u16(0)? != 0).then_some(0);
        for offset in default.into_iter().chain((0..languages).map(|j| 8 + j * 6)) {
            let lang = script.after(offset, 4 + languages * 6)?;
            if lang.u16(0)? != 0 {
                return None;
            }
            let index = lang.u16(2)?;
            if index != u16::MAX {
                *required.get_mut(usize::from(index))? = true;
            }
            for j in 0..lang.count(4)? {
                required.get(lang.count(6 + j * 2)?)?;
            }
        }
    }
    Some(required)
}

fn condition_set_matches(
    fv: Table<'_>,
    cond_set_offset: usize,
    coords: LocationRef<'_>,
) -> Option<bool> {
    let cs = Table(fv.0.get(cond_set_offset..)?);
    let count = cs.count(0)?;
    let min_offset = 2usize.checked_add(count.checked_mul(4)?)?;
    for index in 0..count {
        let cond_off = cs.u32(2 + index * 4)? as usize;
        if cond_off < min_offset {
            return None;
        }
        let cond = Table(cs.0.get(cond_off..)?);
        if cond.u16(0)? != 1 {
            return None;
        }
        let axis_index = usize::from(cond.u16(2)?);
        let min = cond.u16(4)? as i16;
        let max = cond.u16(6)? as i16;
        let coord = coords
            .coords()
            .get(axis_index)
            .map_or(0_i16, |c| c.to_bits());
        if coord < min || coord > max {
            return Some(false);
        }
    }
    Some(true)
}

fn active_feature_substitutions<'a>(
    table: Table<'a>,
    coords: LocationRef<'_>,
    feature_count: usize,
) -> Option<Vec<Option<Table<'a>>>> {
    let mut subs = vec![None; feature_count];
    let fv_offset = table.u32(10)? as usize;
    if fv_offset == 0 {
        return Some(subs);
    }
    if fv_offset < 14 {
        return None;
    }
    let fv = Table(table.0.get(fv_offset..)?);
    if fv.u16(0)? != 1 || fv.u16(2)? != 0 {
        return None;
    }
    let record_count = usize::try_from(fv.u32(4)?).ok()?;
    if record_count > 4096 {
        return None;
    }
    let min_rec_offset = 8usize.checked_add(record_count.checked_mul(8)?)?;
    for index in 0..record_count {
        let at = 8 + index * 8;
        let cond_off = fv.u32(at)? as usize;
        let sub_off = fv.u32(at + 4)? as usize;
        if (cond_off != 0 && cond_off < min_rec_offset)
            || (sub_off != 0 && sub_off < min_rec_offset)
        {
            return None;
        }
        let matches = cond_off == 0 || condition_set_matches(fv, cond_off, coords)?;
        if !matches {
            continue;
        }
        if sub_off != 0 {
            let sub = Table(fv.0.get(sub_off..)?);
            if sub.u16(0)? != 1 || sub.u16(2)? != 0 {
                return None;
            }
            let sub_count = sub.count(4)?;
            let min_alt_offset = 6usize.checked_add(sub_count.checked_mul(6)?)?;
            for s in 0..sub_count {
                let sat = 6 + s * 6;
                let feature_index = usize::from(sub.u16(sat)?);
                let alt_off = sub.u32(sat + 2)? as usize;
                if alt_off < min_alt_offset {
                    return None;
                }
                let alt = Table(sub.0.get(alt_off..)?);
                *subs.get_mut(feature_index)? = Some(alt);
            }
        }
        break;
    }
    Some(subs)
}

fn subtables<'a>(
    bytes: &'a [u8],
    extension: u16,
    tabular_nums: bool,
    coords: LocationRef<'_>,
) -> Option<Vec<(u16, Table<'a>, u16)>> {
    let table = Table(bytes);
    if table.u16(0)? != 1 {
        return None;
    }
    let minor = table.u16(2)?;
    let header = match minor {
        0 => 10,
        1 => 14,
        _ => return None,
    };
    let lookups = table.after(8, header)?;
    // Nested lookups can only run through a contextual rule, all of which
    // must miss. Include required features from every script and language.
    if lookups.count(0)? > 4096 {
        return None;
    }
    let features = table.after(6, header)?;
    let mut reachable = vec![false; lookups.count(0)?];
    let feature_count = features.count(0)?;
    let required = required_features(table.after(4, header)?, feature_count)?;
    let substitutions = if minor == 1 {
        Some(active_feature_substitutions(table, coords, feature_count)?)
    } else {
        None
    };
    for (i, required) in required.into_iter().enumerate() {
        let start = 2 + i * 6;
        let tag = features.0.get(start..start + 4)?;
        let active = required || enabled(tag, tabular_nums);
        let feature = match substitutions.as_ref().and_then(|s| s[i]) {
            Some(alt) => alt,
            None => features.after(start + 4, 2 + feature_count * 6)?,
        };
        if feature.u16(0)? != 0 {
            feature.after(0, 4 + feature.count(2)? * 2)?.u16(0)?;
        }
        for j in 0..feature.count(2)? {
            *reachable.get_mut(feature.count(4 + j * 2)?)? |= active;
        }
    }
    let mut subtables = Vec::new();
    for (index, active) in reachable.into_iter().enumerate() {
        if !active {
            continue;
        }
        let lookup = lookups.at(2 + index * 2)?;
        let kind = lookup.u16(0)?;
        for index in 0..lookup.count(4)? {
            if subtables.len() == 4096 {
                return None;
            }
            let data = lookup.at(6 + index * 2)?;
            let (kind, data) = if kind == extension {
                data.extension()?
            } else {
                (kind, data)
            };
            subtables.push((kind, data, lookup.u16(2)?));
        }
    }
    Some(subtables)
}

fn coverage(table: Table<'_>, glyph: u16) -> Option<Option<usize>> {
    match table.u16(0)? {
        1 => {
            for index in 0..table.count(2)? {
                if table.u16(4 + index * 2)? == glyph {
                    return Some(Some(index));
                }
            }
        }
        2 => {
            for index in 0..table.count(2)? {
                let at = 4 + index * 6;
                let start = table.u16(at)?;
                if (start..=table.u16(at + 2)?).contains(&glyph) {
                    return Some(Some(table.count(at + 4)? + usize::from(glyph - start)));
                }
            }
        }
        _ => return None,
    }
    Some(None)
}

fn coverage_misses(table: Table<'_>, ids: &[u16]) -> Option<()> {
    for &glyph in ids {
        if coverage(table, glyph)?.is_some() {
            return None;
        }
    }
    Some(())
}

fn context_misses(data: Table<'_>, chaining: bool, ids: &[u16]) -> Option<()> {
    // Format 3 names a coverage for every glyph in the rule. A rule cannot match when
    // any one of these coverages has an empty intersection with the repertoire.
    let mut start = if chaining { 2 } else { 4 };
    let groups = if chaining { 3 } else { 1 };
    for _ in 0..groups {
        let count = data.count(if chaining { start } else { 2 })?;
        start += 2;
        for index in 0..count {
            let table = data.at(start + index * 2)?;
            let mut matches = false;
            for &glyph in ids {
                matches |= coverage(table, glyph)?.is_some();
            }
            if !matches {
                return Some(());
            }
        }
        start += count * 2;
    }
    None
}

fn ligatures_miss(data: Table<'_>, ids: &[u16]) -> Option<()> {
    if data.u16(0)? != 1 {
        return None;
    }
    for &glyph in ids {
        let Some(row) = coverage(data.at(2)?, glyph)? else {
            continue;
        };
        if row >= data.count(4)? {
            return None;
        }
        let set = data.at(6 + row * 2)?;
        for index in 0..set.count(0)? {
            let ligature = set.at(2 + index * 2)?;
            let count = ligature.count(2)?;
            let mut matches = true;
            for component in 1..count {
                matches &= ids.contains(&ligature.u16(2 + component * 2)?);
            }
            if matches {
                return None;
            }
        }
    }
    Some(())
}

fn pair_positions(data: Table<'_>, ids: &[u16], proof: &mut Proof) -> Option<()> {
    let formats = data.u16(4)? | data.u16(6)?;
    if formats & !0xff != 0 {
        return None;
    }
    let stride = (data.u16(4)?.count_ones() + data.u16(6)?.count_ones()) as usize * 2;
    let mut record = |left: usize, right: usize, table: Table<'_>, at: usize| {
        // Even a zero-valued second record consumes the next glyph, so
        // the next overlapping pair would not be positioned independently.
        if data.u16(6)? != 0 {
            return None;
        }
        if zero_record(table, at, stride).is_some() {
            return Some(());
        }
        // Only horizontal advance (plus optional VariationIndex/Device delta)
        // on the first glyph can be evaluated by the isolated pair probe.
        if !matches!(data.u16(4)?, 4 | 0x40 | 0x44) {
            return None;
        }
        table.0.get(at..at.checked_add(stride)?)?;
        if left < 10 || right < 10 {
            return proof.exclude(left, right);
        }
        // Bound scratch even when many lookups name the same pair.
        if proof.pairs.len() == 4096 {
            proof.compact_pairs()?;
        }
        proof.pairs.push((left, right));
        Some(())
    };
    for (i, &glyph) in ids.iter().enumerate() {
        let Some(row) = coverage(data.at(2)?, glyph)? else {
            continue;
        };
        match data.u16(0)? {
            1 if row < data.count(8)? => {
                let pairs = data.at(10 + row * 2)?;
                for index in 0..pairs.count(0)? {
                    let at = 2 + index * (stride + 2);
                    let id = pairs.u16(at)?;
                    for (j, _) in ids.iter().enumerate().filter(|&(_, g)| *g == id) {
                        record(i, j, pairs, at + 2)?;
                    }
                }
            }
            2 => {
                let left = class(data.at(8)?, glyph)?;
                let right_count = data.count(14)?;
                if left >= data.count(12)? {
                    return None;
                }
                for (j, &right) in ids.iter().enumerate() {
                    let right = class(data.at(10)?, right)?;
                    if right >= right_count {
                        return None;
                    }
                    let cell = left.checked_mul(right_count)?.checked_add(right)?;
                    let at = cell.checked_mul(stride)?.checked_add(16)?;
                    record(i, j, data, at)?;
                }
            }
            _ => return None,
        }
    }
    Some(())
}

fn zero_record(data: Table<'_>, at: usize, stride: usize) -> Option<()> {
    data.0
        .get(at..at.checked_add(stride)?)?
        .iter()
        .all(|&byte| byte == 0)
        .then_some(())
}

fn class(data: Table<'_>, glyph: u16) -> Option<usize> {
    match data.u16(0)? {
        1 => {
            if let Some(index) = glyph.checked_sub(data.u16(2)?)
                && usize::from(index) < data.count(4)?
            {
                return data.count(6 + usize::from(index) * 2);
            }
        }
        2 => {
            for row in 0..data.count(2)? {
                let at = 4 + row * 6;
                if (data.u16(at)?..=data.u16(at + 2)?).contains(&glyph) {
                    return data.count(at + 4);
                }
            }
        }
        _ => return None,
    }
    Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_second_value_record_still_consumes_the_next_glyph() {
        // PairSet(12, 13) with two zero XAdvance adjustments.
        let mut words = [1_u16, 12, 4, 4, 1, 18, 1, 1, 12, 1, 13, 0, 0];
        let check = |words: &[u16; 13]| {
            let bytes = words.map(u16::to_be_bytes);
            pair_positions(
                Table(bytes.as_flattened()),
                &[12, 13],
                &mut Proof::default(),
            )
        };
        assert_eq!(check(&words), None);
        words[3] = 0;
        assert_eq!(check(&words), Some(()));
    }

    #[test]
    fn only_enabled_or_required_features_can_touch_digits() {
        // One DFLT script with default and named LangSys, one feature and
        // one SingleSubst/SinglePos lookup covering glyph 12.
        let words = [
            1_u16, 0, 10, 40, 54, 1, 0x4446, 0x4c54, 8, 10, 1, 0x454e, 0x4720, 16, 0, 0xffff, 0, 0,
            0xffff, 0, 1, 0, 0, 8, 0, 1, 0, 1, 4, 1, 0, 1, 8, 1, 6, 0, 1, 1, 12,
        ];
        let mut bytes = words.map(u16::to_be_bytes);
        let bytes = bytes.as_flattened_mut();
        let check = |bytes: &[u8], extension, tabular| {
            for (_, data, _) in subtables(bytes, extension, tabular, LocationRef::default())? {
                coverage_misses(data.at(2)?, &[12])?;
            }
            Some(())
        };
        for extension in [7, 9] {
            for tag in [b"liga", b"kern", b"onum", b"frac", b"ss01", b"tnum"] {
                bytes[42..46].copy_from_slice(tag);
                let optional = !matches!(tag, b"liga" | b"kern");
                assert_eq!(check(bytes, extension, false).is_some(), optional);
                assert_eq!(
                    check(bytes, extension, true).is_some(),
                    optional && tag != b"tnum"
                );
                for offset in [30, 36] {
                    bytes[offset..offset + 2].fill(0);
                    assert_eq!(check(bytes, extension, false), None);
                    bytes[offset..offset + 2].fill(0xff);
                }
            }
        }
        for offset in [4, 6, 16, 18, 26, 46, 52] {
            let mut malformed = bytes.to_vec();
            for value in [1_u16, u16::MAX] {
                malformed[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
                assert_eq!(check(&malformed, 7, false), None);
            }
        }
    }

    #[test]
    fn fira_mono_digits_are_independent_with_default_features() {
        use skrifa::MetadataProvider;
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf"
        ))
        .unwrap();
        let font = FontRef::new(&bytes).unwrap();
        let cmap = font.charmap();
        let ids: Vec<_> = ('0'..='9')
            .map(|ch| cmap.map(ch).unwrap().to_u32() as u16)
            .collect();
        let proof = prove(&font, LocationRef::default(), &ids, false).unwrap();
        assert!(proof.uniform_digits && proof.monospaced);
    }

    #[test]
    fn kerning_between_digits_disables_templates_and_excludes_only_the_pair() {
        let words = [1_u16, 12, 4, 0, 1, 18, 1, 1, 13, 1, 13, 0xff68].map(u16::to_be_bytes);
        let data = Table(words.as_flattened());
        let mut proof = Proof {
            uniform_digits: true,
            ..Default::default()
        };
        pair_positions(data, &[12, 13], &mut proof).unwrap();
        assert!(!proof.uniform_digits);
        assert_eq!(proof.excluded, [(1, 1)]);
        assert_eq!(pair_positions(data, &[13, 12], &mut proof), None);
    }

    #[test]
    fn pair_budget_counts_distinct_adjustments() {
        let mut proof = Proof {
            pairs: vec![(10, 11); 4096],
            ..Default::default()
        };
        proof.compact_pairs().unwrap();
        assert_eq!(proof.pairs, [(10, 11)]);
        proof
            .pairs
            .extend((0..2049).map(|i| (10 + i / 64, 10 + i % 64)));
        assert_eq!(proof.compact_pairs(), None);
    }

    #[test]
    fn legacy_kern_rejects_only_pairs_reachable_by_the_repertoire() {
        let legacy_kern_is_zero = |table, ids: &[u16]| visit_kern_pairs(table, ids, |_, _| None);
        let kern = [0_u16, 1, 0, 20, 1, 1, 6, 0, 0, 12, 13, 0xff80].map(u16::to_be_bytes);
        let kern = kern.as_flattened();
        assert_eq!(legacy_kern_is_zero(Table(kern), &[12, 14]), Some(()));
        assert_eq!(legacy_kern_is_zero(Table(kern), &[12, 13]), None);
        assert_eq!(legacy_kern_is_zero(Table(&kern[..22]), &[12, 14]), None);
    }

    #[test]
    fn covered_ligature_components_require_full_shaping() {
        let table = Table(font_test_data::gsub::LIGATURESUBSTFORMAT1_TABLE);
        assert_eq!(ligatures_miss(table, &[0x19, 0x28]), Some(()));
        assert_eq!(ligatures_miss(table, &[0x19, 0x28, 0x17]), None);
    }
}
