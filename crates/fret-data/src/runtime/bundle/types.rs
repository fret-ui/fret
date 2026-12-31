use fret_loader::{
    BundleRole, FIRST_NOMINAL_TYPE_ID, LoadError, NULLABLE_TYPE_BIT, NominalTypeHeader,
    NominalTypeKind, SafeBytes, TY_BOOL_ID, builtin_coarse_ty, discrete_enum_abi_hash,
    verify_type_table_with_units,
};

use super::{CAPACITY, INVALID, take};

#[derive(Default)]
pub(super) struct TypeTable {
    headers: Vec<NominalTypeHeader>,
    children: Vec<u16>,
    units: Vec<u8>,
    token_enums: Vec<(u16, u64)>,
    schema_offset: usize,
}

impl TypeTable {
    pub(super) fn decode<'a>(
        section: Option<(&[u8], u32)>,
        role: BundleRole,
        string: impl Fn(u32) -> Option<&'a str>,
    ) -> Result<Self, LoadError> {
        let Some((bytes, count)) = section else {
            return Ok(Self::default());
        };
        let mut remaining = bytes;
        let header = SafeBytes::new(take(&mut remaining, 1, 16).ok_or(INVALID)?);
        if header.u32_le(0) != Some(count) {
            return Err(INVALID);
        }
        if count > u32::from(NULLABLE_TYPE_BIT - FIRST_NOMINAL_TYPE_ID) {
            return Err(CAPACITY);
        }
        let count = count as usize;
        let child_count = header.u32_le(4).ok_or(INVALID)? as usize;
        let raw_headers = take(&mut remaining, count, 12).ok_or(INVALID)?;
        let raw_children = take(&mut remaining, child_count, 2).ok_or(INVALID)?;
        let raw_units = take(&mut remaining, child_count.div_ceil(8), 1).ok_or(INVALID)?;
        if !child_count.is_multiple_of(8)
            && raw_units
                .last()
                .is_some_and(|bits| bits >> (child_count % 8) != 0)
        {
            return Err(INVALID);
        }

        let mut table = Self {
            schema_offset: bytes.len() - remaining.len(),
            ..Self::default()
        };
        table
            .headers
            .try_reserve_exact(count)
            .map_err(|_| CAPACITY)?;
        table
            .children
            .try_reserve_exact(child_count)
            .map_err(|_| CAPACITY)?;
        table
            .units
            .try_reserve_exact(raw_units.len())
            .map_err(|_| CAPACITY)?;
        for raw in raw_headers.as_chunks::<12>().0 {
            let r = SafeBytes::new(raw);
            if r.u8_at(1) != Some(0) {
                return Err(INVALID);
            }
            table.headers.push(NominalTypeHeader {
                kind: r
                    .u8_at(0)
                    .and_then(NominalTypeKind::from_u8)
                    .ok_or(INVALID)?,
                child_offset: r.u32_le(4).ok_or(INVALID)?,
                child_count: r.u16_le(8).ok_or(INVALID)?,
            });
        }
        for &child in raw_children.as_chunks::<2>().0 {
            table.children.push(u16::from_le_bytes(child));
        }
        table.units.extend_from_slice(raw_units);
        verify_type_table_with_units(&table.headers, &table.children, role, |idx, slot| {
            table.headers.get(idx).is_some_and(|header| {
                table.is_unit(header.child_offset as usize + usize::from(slot))
            })
        })?;

        for (index, (header, raw)) in table
            .headers
            .iter()
            .zip(raw_headers.as_chunks::<12>().0)
            .enumerate()
        {
            let id = FIRST_NOMINAL_TYPE_ID + u16::try_from(index).map_err(|_| CAPACITY)?;
            let first = header.child_offset as usize;
            for slot in 0..usize::from(header.child_count) {
                let child_index = first + slot;
                if table.is_unit(child_index)
                    && (header.kind != NominalTypeKind::Enum
                        || table.children.get(child_index) != Some(&TY_BOOL_ID))
                {
                    return Err(INVALID);
                }
            }
            let raw = SafeBytes::new(raw);
            let symbol = u32::from(raw.u16_le(2).ok_or(INVALID)?)
                | (u32::from(raw.u16_le(10).ok_or(INVALID)?) << 16);
            if let Some(symbol) = symbol.checked_sub(1) {
                if role != BundleRole::Mod || header.kind != NominalTypeKind::Enum {
                    return Err(INVALID);
                }
                let invalid = LoadError::TokenAbiMismatch;
                if !(0..usize::from(header.child_count)).all(|slot| table.is_unit(first + slot)) {
                    return Err(invalid);
                }
                let mut parts = string(symbol).ok_or(invalid)?.split('\0');
                let name = parts.next().ok_or(invalid)?;
                if parts.clone().count() != usize::from(header.child_count) {
                    return Err(invalid);
                }
                let hash = discrete_enum_abi_hash(name, parts).ok_or(invalid)?;
                table.token_enums.try_reserve(1).map_err(|_| CAPACITY)?;
                table.token_enums.push((id, hash));
            }
        }
        Ok(table)
    }

    pub(super) fn schema_offset(&self) -> usize {
        self.schema_offset
    }

    pub(super) fn token_enum_hash(&self, ty: u16) -> Option<u64> {
        let index = self
            .token_enums
            .binary_search_by_key(&ty, |&(id, _)| id)
            .ok()?;
        self.token_enums.get(index).map(|&(_, hash)| hash)
    }

    fn header(&self, ty: u16) -> Option<&NominalTypeHeader> {
        self.headers
            .get(usize::from(base(ty).checked_sub(FIRST_NOMINAL_TYPE_ID)?))
    }

    pub(super) fn kind(&self, ty: u16) -> Option<NominalTypeKind> {
        Some(self.header(ty)?.kind)
    }

    pub(super) fn slot_count(&self, ty: u16) -> Option<u16> {
        Some(self.header(ty)?.child_count)
    }

    pub(super) fn child(&self, ty: u16, slot: u16) -> Option<u16> {
        let header = self.header(ty)?;
        let slot = if header.kind == NominalTypeKind::List {
            0
        } else {
            slot
        };
        if slot >= header.child_count {
            return None;
        }
        let index = (header.child_offset as usize).checked_add(usize::from(slot))?;
        (!self.is_unit(index))
            .then(|| self.children.get(index).copied())
            .flatten()
    }

    fn is_unit(&self, index: usize) -> bool {
        self.units
            .get(index / 8)
            .is_some_and(|bits| bits & (1 << (index % 8)) != 0)
    }

    pub(super) fn coarse(&self, ty: u16) -> Option<u8> {
        let ty = base(ty);
        builtin_coarse_ty(ty).or_else(|| {
            self.kind(ty).map(|kind| {
                if kind == NominalTypeKind::Enum {
                    11
                } else {
                    14
                }
            })
        })
    }
}

pub(super) fn base(ty: u16) -> u16 {
    ty & !NULLABLE_TYPE_BIT
}

pub(super) fn is_nullable(ty: u16) -> bool {
    ty & NULLABLE_TYPE_BIT != 0
}
