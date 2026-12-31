//! Prove a static alphabet with independent digits and horizontal pair advances.

use skrifa::{FontRef, Tag};

#[derive(Default)]
pub(super) struct Proof {
    pub uniform_digits: bool,
    pub monospaced: bool,
    pub pairs: Vec<(usize, usize)>,
}

pub(super) fn prove(font: &FontRef<'_>, ids: &[u16]) -> Option<Proof> {
    let table = |tag: [u8; 4]| font.table_data(Tag::new(&tag)).map(|data| data.as_bytes());
    if [*b"mort", *b"morx", *b"kerx", *b"DMAP", *b"fvar", *b"trak"]
        .into_iter()
        .any(|tag| table(tag).is_some())
    {
        return None;
    }
    if let Some(gdef) = table(*b"GDEF").map(Table)
        && gdef.u16(4)? != 0
    {
        let classes = gdef.at(4)?;
        for &id in ids {
            if class(classes, id)? == 3 {
                return None;
            }
        }
    }
    if let Some(gsub) = table(*b"GSUB") {
        for (kind, data, _) in subtables(gsub, 7)? {
            match kind {
                4 => ligatures_miss(data, ids)?,
                5 | 6 if data.u16(0)? == 3 => context_misses(data, kind == 6, ids)?,
                1..=6 | 8 => coverage_misses(data.at(2)?, ids)?,
                _ => return None,
            }
        }
    }
    if let Some(kern) = table(*b"kern") {
        legacy_kern_is_zero(Table(kern), ids)?;
    }
    let count = Table(table(*b"hhea")?).count(34)?.checked_sub(1)?;
    let hmtx = Table(table(*b"hmtx")?);
    let advance = |id: u16| hmtx.u16(usize::from(id).min(count) * 4);
    let first = advance(ids[0])?;
    let mut proof = Proof {
        uniform_digits: first > 0 && ids[..10].iter().all(|&id| advance(id) == Some(first)),
        ..Proof::default()
    };
    if let Some(gpos) = table(*b"GPOS") {
        for (kind, data, flags) in subtables(gpos, 9)? {
            match kind {
                // IgnoreMarks cannot skip over a member of the proven alphabet.
                2 if flags & !8 == 0 => pair_positions(data, ids, &mut proof)?,
                7 | 8 if data.u16(0)? == 3 => context_misses(data, kind == 8, ids)?,
                1..=8 => coverage_misses(data.at(2)?, ids)?,
                _ => return None,
            }
        }
    }
    proof.monospaced = proof.pairs.is_empty() && ids.iter().all(|&id| advance(id) == Some(first));
    Some(proof)
}

fn legacy_kern_is_zero(table: Table<'_>, ids: &[u16]) -> Option<()> {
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
                return None;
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

    fn count(self, at: usize) -> Option<usize> {
        usize::from(self.u16(at)?).into()
    }

    fn at(self, at: usize) -> Option<Self> {
        self.0.get(self.count(at)?..).map(Self)
    }

    fn extension(self) -> Option<(u16, Self)> {
        if self.u16(0)? != 1 {
            return None;
        }
        let start = u32::from_be_bytes(self.0.get(4..8)?.try_into().ok()?) as usize;
        Some((self.u16(2)?, Self(self.0.get(start..)?)))
    }
}

fn subtables(bytes: &[u8], extension: u16) -> Option<Vec<(u16, Table<'_>, u16)>> {
    let table = Table(bytes);
    if table.u16(0)? != 1 {
        return None;
    }
    let lookups = table.at(8)?;
    // Nested lookups can only run through a contextual rule, all of which
    // must miss. Check every top-level feature, regardless of language.
    if table.u16(2)? != 0 || lookups.count(0)? > 4096 {
        return None;
    }
    let features = table.at(6)?;
    let mut reachable = vec![false; lookups.count(0)?];
    for i in 0..features.count(0)? {
        let feature = features.at(6 + i * 6)?;
        for j in 0..feature.count(2)? {
            *reachable.get_mut(feature.count(4 + j * 2)?)? = true;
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
        if zero_record(table, at, stride).is_some() {
            return Some(());
        }
        if left < 10
            || right < 10
            || data.u16(4)? != 4
            || data.u16(6)? != 0
            || proof.pairs.len() >= 2048
        {
            return None;
        }
        table.u16(at)?;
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
    fn legacy_kern_rejects_only_pairs_reachable_by_the_repertoire() {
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
