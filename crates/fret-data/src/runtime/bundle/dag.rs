use std::ops::Range;

use fret_loader::{
    BundleRole, LoadError, SafeBytes, VerifiedHostBusBindings, expr_dag::*,
    schema::ENV_SHORTCUT_USES_COMMAND_SLOT, type_table::*,
};

use super::{
    CAPACITY, DagSource,
    catalog::{Catalog, Signature},
    symbols::{ConstantValue, SymbolPool},
    types::{TypeTable, is_nullable},
};

const INVALID: LoadError = LoadError::InvalidExprDagTopology;
const HEADER_WIDTH: usize = 16;
const DESC_WIDTH: usize = 16;
const OP_WIDTH: usize = 8;
const INPUT_PROMPT: u16 = u16::MAX;

/// A verified, bundle-local ABI v1 expression program.
#[derive(Debug, Clone, Copy)]
pub struct Dag<'a> {
    /// Contiguous little-endian 8-byte operations, in register order.
    pub ops: &'a [u8],
    /// Exact types inferred during verification, one per instruction. Branch markers use Bool.
    pub reg_types: &'a [u16],
    /// First bundle constant. Constant instruction operands are relative to this index.
    pub const_base: u32,
    /// Exact type ID of the result register.
    pub result_ty: u16,
    /// Bundle-local owner ID.
    pub owner: u16,
    /// Owner class used to check the opcode allowlist.
    pub kind: DagOwnerKind,
    sources: &'a [[u8; 8]],
}

impl Dag<'_> {
    pub(in crate::runtime) fn same_sources(&self, other: &Self) -> bool {
        self.sources == other.sources
    }

    /// Looks up the exact expected type for the source identified by these operands.
    pub fn source_type(&self, opcode: u8, a: u16, b: u16) -> Option<u16> {
        let index = find_source(self.sources, (opcode, a, b))?;
        self.sources.get(index).map(|raw| decode_source(raw).ty)
    }

    /// Iterates the source contracts for host and owner resolution during mount.
    pub fn sources(&self) -> impl ExactSizeIterator<Item = DagSource> + '_ {
        self.sources.iter().map(decode_source)
    }

    pub(in crate::runtime) fn scroll_fields(&self) -> u8 {
        self.sources().fold(0, |fields, source| {
            fields
                | match (source.opcode, source.a) {
                    (OP_LOAD_SCROLL_PROGRESS, 0) => 1,
                    (OP_LOAD_SCROLL_PROGRESS, 1) => 2,
                    (OP_LOAD_SCROLL_CAN_SCROLL, 0) => 4,
                    (OP_LOAD_SCROLL_CAN_SCROLL, 1) => 8,
                    _ => 0,
                }
        })
    }
}

fn decode_source(&[opcode, _, a0, a1, b0, b1, t0, t1]: &[u8; 8]) -> DagSource {
    DagSource {
        opcode,
        a: u16::from_le_bytes([a0, a1]),
        b: u16::from_le_bytes([b0, b1]),
        ty: u16::from_le_bytes([t0, t1]),
    }
}

fn source_key(raw: &[u8; 8]) -> (u8, u16, u16) {
    let DagSource { opcode, a, b, .. } = decode_source(raw);
    (opcode, a, b)
}

fn find_source(tape: &[[u8; 8]], key: (u8, u16, u16)) -> Option<usize> {
    tape.binary_search_by_key(&key, source_key).ok()
}

#[derive(Default)]
pub(super) struct DagTable {
    count: usize,
    op_base: usize,
    reg_types: Vec<u16>,
    pub(super) reads_hdr_env: bool,
    pub(super) reads_scroll_queries: bool,
    pub(super) reads_containers: bool,
    has_slot_owners: Vec<u16>,
    pub(super) constant: Vec<bool>,
}

impl DagTable {
    pub(super) fn owner_uses_has_slot(&self, owner: u16) -> bool {
        self.has_slot_owners.binary_search(&owner).is_ok()
    }
    pub(super) fn len(&self) -> usize {
        self.count
    }

    pub(super) fn constant_range(
        &self,
        bytes: &[u8],
        id: u32,
        total: usize,
    ) -> Option<Range<usize>> {
        let start = self.descriptor(bytes, id)?.u32_le(12)? as usize;
        let end = self
            .descriptor(bytes, id + 1)
            .and_then(|next| next.u32_le(12))
            .map_or(total, |end| end as usize);
        Some(start..end)
    }

    pub(super) fn dag_using_constant(&self, bytes: &[u8], constant: u32) -> Option<u32> {
        let descriptors = bytes
            .get(HEADER_WIDTH..self.op_base)?
            .as_chunks::<DESC_WIDTH>()
            .0;
        let index = descriptors.partition_point(|raw| {
            SafeBytes(raw)
                .u32_le(12)
                .is_some_and(|base| base <= constant)
        });
        u32::try_from(index.checked_sub(1)?).ok()
    }

    pub(super) fn decode(
        section: Option<(&[u8], u32)>,
        verify: Verification<'_>,
    ) -> Result<Self, LoadError> {
        let Some((bytes, directory_count)) = section else {
            if verify.symbols.source_count() != 0 || verify.symbols.constant_count() != 0 {
                return Err(INVALID);
            }
            return Ok(Self::default());
        };
        let (count, op_base) = verify_flat_expr_dag_directory(bytes, verify.role)?;
        if count != verify.symbols.source_count() || count != directory_count as usize {
            return Err(INVALID);
        }
        let total_ops = bytes.len().checked_sub(op_base).ok_or(INVALID)? / OP_WIDTH;
        let mut table = Self {
            count,
            op_base,
            constant: Vec::with_capacity(count),
            ..Self::default()
        };
        table
            .reg_types
            .try_reserve_exact(total_ops)
            .map_err(|_| CAPACITY)?;
        table.reg_types.resize(total_ops, TY_BOOL_ID);
        let mut const_base = 0;
        let mut op_start: usize = 0;
        for id in 0..directory_count {
            let dag = table
                .get(bytes, verify.symbols, verify.raw_symbols, id)
                .ok_or(INVALID)?;
            let end = if id + 1 == directory_count {
                verify.symbols.constant_count()
            } else {
                table
                    .descriptor(bytes, id + 1)
                    .and_then(|desc| desc.u32_le(12))
                    .ok_or(INVALID)?
            };
            let const_count = end.checked_sub(const_base).ok_or(INVALID)? as usize;
            let op_count = dag.ops.len() / OP_WIDTH;
            if dag.const_base != const_base
                || end > verify.symbols.constant_count()
                || const_count > op_count
                || dag.sources.len() > op_count
            {
                return Err(INVALID);
            }
            let reads_scroll_queries = dag.scroll_fields() != 0;
            let uses_has_slot = dag.sources().any(|source| source.opcode == OP_HAS_SLOT);
            let owner = dag.owner;
            let reads_containers = dag.sources().any(|s| s.opcode == OP_LOAD_CONTAINER);
            let (types, reads_hdr_env) = verify.dag(dag, const_count)?;
            let constant = verify.constant_program(dag, &types);
            table.constant.push(constant);
            table.reads_containers |= reads_containers;
            table.reads_hdr_env |= reads_hdr_env;
            table.reads_scroll_queries |= reads_scroll_queries;
            if uses_has_slot && !table.has_slot_owners.contains(&owner) {
                table.has_slot_owners.push(owner);
            }
            let op_end = op_start.checked_add(op_count).ok_or(INVALID)?;
            table
                .reg_types
                .get_mut(op_start..op_end)
                .ok_or(INVALID)?
                .copy_from_slice(types.get(..op_count).ok_or(INVALID)?);
            op_start = op_end;
            const_base = end;
        }
        table.has_slot_owners.sort_unstable();
        Ok(table)
    }

    fn descriptor<'a>(&self, bytes: &'a [u8], id: u32) -> Option<SafeBytes<'a>> {
        let id = id as usize;
        if id >= self.count {
            return None;
        }
        let offset = id.checked_mul(DESC_WIDTH)?.checked_add(HEADER_WIDTH)?;
        SafeBytes(bytes).slice(offset, DESC_WIDTH).map(SafeBytes)
    }

    pub(super) fn get<'a>(
        &'a self,
        bytes: &'a [u8],
        symbols: &SymbolPool,
        raw_symbols: &'a [u8],
        id: u32,
    ) -> Option<Dag<'a>> {
        let desc = self.descriptor(bytes, id)?;
        let start = desc.u32_le(0)? as usize;
        let count = usize::from(desc.u16_le(4)?);
        let offset = start.checked_mul(OP_WIDTH)?.checked_add(self.op_base)?;
        let len = count.checked_mul(OP_WIDTH)?;
        if desc.u8_at(8) != Some(0) {
            return None;
        }
        Some(Dag {
            ops: SafeBytes(bytes).slice(offset, len)?,
            reg_types: self.reg_types.get(start..start.checked_add(count)?)?,
            const_base: desc.u32_le(12)?,
            result_ty: desc.u16_le(6)?,
            owner: desc.u16_le(10)?,
            kind: DagOwnerKind::from_u8(desc.u8_at(9)?)?,
            sources: symbols.source_tape(raw_symbols, id)?,
        })
    }
}

pub(super) struct Verification<'a> {
    pub(super) symbols: &'a SymbolPool,
    pub(super) raw_symbols: &'a [u8],
    pub(super) types: &'a TypeTable,
    pub(super) bus: Option<VerifiedHostBusBindings<'a>>,
    pub(super) catalog: Catalog,
    pub(super) role: BundleRole,
    pub(super) allow_mod_hdr: bool,
}

impl Verification<'_> {
    // Classify the verified image, since a ROM can survive presentation edits.
    // Only literal operations with no ambient reads can be shared by all frames.
    fn constant_program(&self, dag: Dag<'_>, types: &[u16]) -> bool {
        if !dag.sources.is_empty() {
            return false;
        }
        for (op, &ty) in dag.ops.as_chunks::<8>().0.iter().zip(types) {
            match op[0] {
                OP_CONST_SCALAR
                    if matches!(ty & !NULLABLE_TYPE_BIT, TY_LENGTH_ID | TY_SIZE_SPEC_ID) =>
                {
                    let slot = dag.const_base + u32::from(u16::from_le_bytes([op[2], op[3]]));
                    let Some(value) = self.symbols.constant(self.raw_symbols, slot) else {
                        return false;
                    };
                    if !matches!(value.value, ConstantValue::Bits(bits) if bits >> 32 == u64::from(fret_loader::LEN_TAG_PX))
                    {
                        return false;
                    }
                }
                OP_CONST_SCALAR | OP_CONST_COLOR | OP_CONSTRUCT_SIZE | OP_MAKE_COMPOSITE => {}
                _ => return false,
            }
        }
        true
    }

    fn dag(
        &self,
        dag: Dag<'_>,
        const_count: usize,
    ) -> Result<([u16; MAX_DAG_LEN], bool), LoadError> {
        let types = self.types;
        let constant_ty = |id, color| {
            if usize::from(id) >= const_count {
                return None;
            }
            let absolute = dag.const_base.checked_add(u32::from(id))?;
            let constant = self.symbols.constant(self.raw_symbols, absolute)?;
            (matches!(constant.value, ConstantValue::Color(_)) == color).then_some(constant.ty)
        };
        let register_types = verify_single_flat_expr_dag(
            dag.ops,
            DagVerification {
                role: self.role,
                owner_kind: dag.kind,
                allow_mod_hdr_headroom: self.allow_mod_hdr,
                expected_result_ty_id: dag.result_ty,
            },
            types,
            |opcode, a, b| match opcode {
                OP_CONST_SCALAR | OP_CONST_COLOR => constant_ty(a, opcode == OP_CONST_COLOR),
                _ => dag.source_type(opcode, a, b),
            },
            |id, operands, b, c| self.i18n_type(dag, id, operands, b, c),
        )?;
        Ok((register_types, self.verify_tape(dag, const_count)?))
    }

    fn verify_tape(&self, dag: Dag<'_>, const_count: usize) -> Result<bool, LoadError> {
        let mut previous = None;
        let mut reads_hdr_env = false;
        for row in dag.sources {
            let &[_, reserved, ..] = row;
            let source = decode_source(row);
            let key = (source.opcode, source.a, source.b);
            if reserved != 0 || previous.is_some_and(|previous| key <= previous) {
                return Err(INVALID);
            }
            self.verify_source(dag.kind, source)?;
            reads_hdr_env |= source.opcode == OP_LOAD_TOKEN && source.a == 1 && source.b <= 1;
            previous = Some(key);
        }

        let mut sources_seen = [false; MAX_DAG_LEN];
        let mut constants_seen = [false; MAX_DAG_LEN];
        for &[opcode, _, a0, a1, b0, b1, ..] in dag.ops.as_chunks::<OP_WIDTH>().0 {
            let a = u16::from_le_bytes([a0, a1]);
            let b = u16::from_le_bytes([b0, b1]);
            let source = match opcode {
                OP_CONST_SCALAR | OP_CONST_COLOR => {
                    *constants_seen.get_mut(usize::from(a)).ok_or(INVALID)? = true;
                    continue;
                }
                OP_LOAD_I18N => (opcode, a, 0),
                OP_LOAD_TOKEN
                | OP_LOAD_PARAM
                | OP_LOAD_EXTERN
                | OP_LOAD_STATE
                | OP_LOAD_CONTEXT
                | OP_LOAD_CONTAINER
                | OP_LOAD_SCROLL_PROGRESS
                | OP_LOAD_SCROLL_CAN_SCROLL
                | OP_IS_PROVIDED
                | OP_HAS_SLOT => (opcode, a, b),
                _ => continue,
            };
            let index = find_source(dag.sources, source).ok_or(INVALID)?;
            *sources_seen.get_mut(index).ok_or(INVALID)? = true;
        }
        if sources_seen
            .get(..dag.sources.len())
            .ok_or(INVALID)?
            .contains(&false)
            || constants_seen
                .get(..const_count)
                .ok_or(INVALID)?
                .contains(&false)
        {
            return Err(INVALID);
        }
        Ok(reads_hdr_env)
    }

    fn verify_source(&self, owner: DagOwnerKind, source: DagSource) -> Result<(), LoadError> {
        let DagSource { opcode, a, b, ty } = source;
        self.types.coarse(ty).ok_or(INVALID)?;
        let valid = match opcode {
            OP_LOAD_TOKEN => match (a, b) {
                (0, 0..=5) | (1, 5) => ty == TY_LENGTH_ID,
                (0, 6..=7) | (1, 0..=1) => ty == TY_NUMBER_ID,
                (0, 8) | (1, 2..=4 | 6 | ENV_SHORTCUT_USES_COMMAND_SLOT) => ty == TY_BOOL_ID,
                (1, 7) => ty == TY_STRING_ID | NULLABLE_TYPE_BIT,
                (2..=255, _) => true,
                _ => false,
            },
            OP_LOAD_EXTERN if b == 0 => self
                .bus
                .and_then(|bus| bus.extern_slot(usize::from(a)))
                .is_some(),
            OP_LOAD_CONTAINER => a <= 1 && b == 0 && ty == TY_LENGTH_ID,
            OP_LOAD_SCROLL_PROGRESS | OP_LOAD_SCROLL_CAN_SCROLL => {
                let expected = if opcode == OP_LOAD_SCROLL_PROGRESS {
                    TY_RATIO_ID
                } else {
                    TY_BOOL_ID
                };
                owner == DagOwnerKind::AppComponent && a <= 1 && b == 0 && ty == expected
            }
            OP_IS_PROVIDED => b == 0 && ty == TY_BOOL_ID,
            OP_HAS_SLOT => {
                let symbol = u32::from(a) | (u32::from(b) << 16);
                owner == DagOwnerKind::AppComponent
                    && ty == TY_BOOL_ID
                    && (symbol == u32::MAX
                        || self.symbols.string(self.raw_symbols, symbol).is_some())
            }
            OP_LOAD_I18N => b == 0 && self.i18n_result(a) == Some(ty),
            OP_LOAD_PARAM | OP_LOAD_STATE | OP_LOAD_CONTEXT => b == 0,
            _ => false,
        };
        if valid { Ok(()) } else { Err(INVALID) }
    }

    fn i18n_result(&self, id: u16) -> Option<u16> {
        if id == INPUT_PROMPT {
            return Some(TY_RICH_TEXT_ID);
        }
        let signature = self.catalog.signature(id)?;
        Some(if signature.inline == 0 {
            TY_STRING_ID
        } else {
            TY_RICH_TEXT_ID
        })
    }

    fn i18n_type(
        &self,
        dag: Dag<'_>,
        id: u16,
        operands: [Option<u16>; 3],
        b: u16,
        c: u16,
    ) -> Option<u16> {
        let [None, args, inline] = operands else {
            return None;
        };
        let types = self.types;
        if id == INPUT_PROMPT {
            let request = args?;
            if is_nullable(request)
                || types.kind(request) != Some(NominalTypeKind::Tuple)
                || !matches!(types.slot_count(request), Some(1 | 2))
                || inline.is_some()
                || c != 0
            {
                return None;
            }
        } else {
            let Signature {
                args: arg_count,
                inline: inline_count,
            } = self.catalog.signature(id)?;
            if !i18n_fields(types, args, b, arg_count, |ty| {
                matches!(
                    ty,
                    TY_STRING_ID | TY_INT_ID | TY_U64_ID | TY_NUMBER_ID | TY_RATIO_ID | TY_BOOL_ID
                )
            }) || !i18n_fields(types, inline, c, inline_count, |ty| {
                matches!(ty, TY_RICH_SPAN_ID | TY_RICH_TEXT_ID)
            }) {
                return None;
            }
        }
        let result = self.i18n_result(id)?;
        (dag.source_type(OP_LOAD_I18N, id, 0) == Some(result)).then_some(result)
    }
}

impl DagTypeTable for TypeTable {
    fn kind(&self, ty: u16) -> Option<NominalTypeKind> {
        Self::kind(self, ty)
    }

    fn coarse(&self, ty: u16) -> Option<u8> {
        Self::coarse(self, ty)
    }

    fn slot_count(&self, ty: u16) -> Option<u16> {
        Self::slot_count(self, ty)
    }

    fn child(&self, ty: u16, slot: u16) -> Option<u16> {
        Self::child(self, ty, slot)
    }
}

fn i18n_fields(
    types: &TypeTable,
    ty: Option<u16>,
    immediate: u16,
    count: u16,
    allowed: impl Fn(u16) -> bool,
) -> bool {
    match ty {
        None => immediate == 0 && count == 0,
        Some(ty) => {
            !is_nullable(ty)
                && matches!(
                    types.kind(ty),
                    Some(NominalTypeKind::Struct | NominalTypeKind::Tuple)
                )
                && types.slot_count(ty) == Some(count)
                && (0..count).all(|slot| types.child(ty, slot).is_some_and(&allowed))
        }
    }
}
