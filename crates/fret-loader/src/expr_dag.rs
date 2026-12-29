use crate::container::BundleRole;
use crate::error::{LoadError, SafeBytes};
use crate::type_table::{
    FIRST_NOMINAL_TYPE_ID, NULLABLE_TYPE_BIT, NominalTypeKind, TAINT_CONTAINS_SECRET,
    TAINT_OUTER_SECRET, TAINT_PUBLIC, TY_ANGLE_ID, TY_BOOL_ID, TY_COLOR_ID, TY_DURATION_ID,
    TY_GRADIENT_ID, TY_INT_ID, TY_LENGTH_ID, TY_NULL_LITERAL, TY_NUMBER_ID, TY_RATIO_ID,
    TY_RICH_SPAN_ID, TY_RICH_TEXT_ID, TY_SIZE_SPEC_ID, TY_STRING_ID, TY_TRACK_SIZE_ID, TY_U64_ID,
    join_taint, merge_branch_types, taint_of_type_id, type_assignable_to_slot,
};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DagOwnerKind {
    AppComponent = 0,
    AppSkin = 1,
    ModOverride = 2,
    ModSkin = 3,
}

impl DagOwnerKind {
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::AppComponent),
            1 => Some(Self::AppSkin),
            2 => Some(Self::ModOverride),
            3 => Some(Self::ModSkin),
            _ => None,
        }
    }
}

/// Returns whether a Mod may read the given token address.
pub const fn mod_allows_token_load(schema: u16, slot: u16, hdr_granted: bool) -> bool {
    match (schema, slot) {
        (0, _) => false,
        (1, 0..=1) => hdr_granted,
        (1, 2..=3) => true,
        (1, _) => false,
        _ => true,
    }
}

crate::fingerprint::abi_constants! { VM_CONSTANTS;
    pub const MAX_DAG_LEN: usize = 256;
    pub const MAX_BRANCH_DEPTH: usize = 16;
    pub const FMT_PRECISION_FLAG: u16 = 0x0100;
    pub const FMT_MAX_PRECISION: u16 = 18;
    pub const DAG_HEADER_LEN: usize = 16;
    pub const DAG_DESCRIPTOR_LEN: usize = 16;
    pub const OP_BYTES: usize = 8;
    const REG_A: u8 = 1;
    const REG_B: u8 = 2;
    const REG_C: u8 = 4;
    const COARSE_TYPE_SHIFT: u8 = 3;
    const COARSE_TYPE_MASK: u8 = 0x0F;
    const NULLABLE_RESULT: u8 = 0x80;
    const FMT_PRECISION_MASK: u16 = 0x00FF;

    // Shared pure static & algebraic opcodes: 0x01..=0x13 (zero host bus, zero ambient state; shared by App & Mod)
    pub const OP_CONST_SCALAR: u8 = 0x01;
    pub const OP_CONST_COLOR: u8 = 0x02;
    pub const OP_LOAD_TOKEN: u8 = 0x03;
    pub const OP_LOAD_PSEUDO_STATE: u8 = 0x04;

    pub const OP_PURE_ARITH: u8 = 0x05;
    pub const OP_PURE_CLAMP: u8 = 0x06;
    pub const OP_PURE_COLOR_OP: u8 = 0x07;
    pub const OP_BUILD_GRADIENT: u8 = 0x08;
    pub const OP_SELECT: u8 = 0x09;
    pub const OP_BRANCH_FALSE: u8 = 0x0A;
    pub const OP_EQ_NE_CMP: u8 = 0x0B;
    pub const OP_IS_NULL: u8 = 0x0C;
    pub const OP_PHI_MERGE: u8 = 0x0D;
    pub const OP_FIELD_OR_TUPLE_GET: u8 = 0x0E;
    pub const OP_UNWRAP_OPT: u8 = 0x0F;
    pub const OP_MAKE_COMPOSITE: u8 = 0x10;
    pub const OP_LIST_LEN: u8 = 0x11;
    pub const OP_IS_VARIANT: u8 = 0x12;
    pub const OP_VARIANT_PAYLOAD_GET: u8 = 0x13;

    // Parameter and live-state extension opcodes: 0x14..=0x23
    pub const OP_LOAD_PARAM: u8 = 0x14;
    pub const OP_LOAD_EXTERN: u8 = 0x15;
    pub const OP_LOAD_STATE: u8 = 0x16;
    pub const OP_LOAD_CONTEXT: u8 = 0x17;
    pub const OP_LOAD_CONTAINER: u8 = 0x18;
    pub const OP_INDEX_LIST: u8 = 0x19;
    pub const OP_LOAD_I18N: u8 = 0x1A;
    pub const OP_CONSTRUCT_SIZE: u8 = 0x1B;
    pub const OP_IS_PROVIDED: u8 = 0x1C;
    pub const OP_RICH_SPAN: u8 = 0x1D;
    pub const OP_BUILD_RICH_TEXT: u8 = 0x1E;
    pub const OP_WRAP_SECRET: u8 = 0x1F;
    pub const OP_FORMAT: u8 = 0x20;
    pub const OP_LOAD_SCROLL_PROGRESS: u8 = 0x21;
    pub const OP_LOAD_SCROLL_CAN_SCROLL: u8 = 0x22;
    pub const OP_KEY_CHORD: u8 = 0x23;
    /// Shares the wire byte with `OP_KEY_CHORD` and uses a distinct register mask.
    pub const OP_BOUNDED_LOOKUP: u8 = 0x23;
    pub const OP_KEYED_LOOKUP: u8 = 0x24;
    pub const LOOKUP_REG_MASK: u8 = 0b101;
    /// Immediate B selects a struct field ordinal or membership in a scalar list.
    pub const LOOKUP_CONTAINS: u16 = u16::MAX;

    pub const KEY_CHORD_CAPTION: u16 = 0;
    pub const KEY_CHORD_ARIA: u16 = 1;

    // Frozen v1 scalar modes. These are immediates in arg_c when c_is_reg is clear.
    pub const ARITH_ADD: u16 = 0;
    pub const ARITH_SUB: u16 = 1;
    pub const ARITH_MUL: u16 = 2;
    pub const ARITH_DIV: u16 = 3;
    pub const ARITH_REM: u16 = 4;
    pub const ARITH_NEG: u16 = 5;
    pub const ARITH_NOT: u16 = 6;
    pub const ARITH_LT: u16 = 7;
    pub const ARITH_LE: u16 = 8;
    pub const ARITH_GT: u16 = 9;
    pub const ARITH_GE: u16 = 10;
    // Modes 11 and 12 are reserved. Short-circuit logic uses structured branches.
    pub const ARITH_RATIO: u16 = 13;
    pub const ARITH_MIN: u16 = 14;
    pub const ARITH_MAX: u16 = 15;
    pub const ARITH_ABS: u16 = 16;
    pub const ARITH_ROUND: u16 = 17;
    pub const ARITH_FLOOR: u16 = 18;
    pub const ARITH_CEIL: u16 = 19;
    pub const ARITH_SIN: u16 = 20;
    pub const ARITH_COS: u16 = 21;
    pub const ARITH_ATAN2: u16 = 22;
    pub const ARITH_NUMBER: u16 = 23;
    pub const ARITH_PCT: u16 = 24;
    pub const ARITH_CONCAT: u16 = 25;
    pub const ARITH_LENGTH_TO_SIZE: u16 = 26;
    pub const ARITH_LENGTH_TO_TRACK: u16 = 27;
    pub const ARITH_LERP: u16 = 28;
    pub const ARITH_INVERSE_LERP: u16 = 29;
    pub const ARITH_REMAP: u16 = 30;

    pub const COLOR_WITH_ALPHA: u16 = 1;
    pub const COLOR_LINEAR_RGBA: u16 = 2;
    pub const COLOR_SRGBA: u16 = 3;
    // Compiler IR selectors for three-register color operations. On the wire,
    // arg_c holds the third register and the first input type selects the operation.
    pub const COLOR_MIX: u16 = 4;
    pub const COLOR_OKLCH: u16 = 5;
    pub const GRADIENT_LINEAR: u16 = 0;
    pub const GRADIENT_RADIAL: u16 = 1;
    pub const GRADIENT_CONIC: u16 = 2;
    pub const SIZE_FR: u16 = 0;
    pub const SIZE_FLEX_FIT: u16 = 1;
    pub const SIZE_MINMAX: u16 = 2;
    pub const SIZE_FIT_CONTENT: u16 = 3;
    pub const SIZE_TRACK_FR: u16 = 4;
    pub const SIZE_FROM_LENGTH: u16 = 5;
    pub const SIZE_REPEAT: u16 = 6;
    pub const SIZE_AUTO_FILL: u16 = 7;
    pub const SIZE_AUTO_FIT: u16 = 8;
    // Pure-opcode owners reuse the sizing modes as a separate arithmetic range.
    pub const ARITH_SIZE_MODE_BASE: u16 = 32;
    pub const ARITH_SIZE_MODE_END: u16 = ARITH_SIZE_MODE_BASE + SIZE_AUTO_FIT;
    pub const ARITH_SQRT: u16 = 41;
    pub const ARITH_HYPOT: u16 = 42;
}

/// Queries over a verified bundle-local type table.
pub trait DagTypeTable {
    fn kind(&self, ty: u16) -> Option<NominalTypeKind>;
    fn inherent(&self, ty: u16) -> Option<u8>;
    fn coarse(&self, ty: u16) -> Option<u8>;
    fn slot_count(&self, ty: u16) -> Option<u16>;
    fn child(&self, ty: u16, slot: u16) -> Option<u16>;
    fn secret_of(&self, inner: u16) -> Option<u16>;
}

fn secret_inner(types: &impl DagTypeTable, ty: u16) -> Option<u16> {
    if types.kind(ty) == Some(NominalTypeKind::SecretWrap) {
        types.child(ty, 0)
    } else {
        None
    }
}

fn lift_result(types: &impl DagTypeTable, result: u16, taint: u8) -> Option<u16> {
    if taint == TAINT_PUBLIC {
        return Some(result);
    }
    let secret = types.secret_of(result)?;
    ((secret & NULLABLE_TYPE_BIT) == 0
        && secret_inner(types, secret) == Some(result)
        && taint_of_type_id(secret, &|ty| types.inherent(ty)) == Some(TAINT_OUTER_SECRET))
    .then_some(secret)
}

/// Infers a scalar operator's exact result from its register types and immediate fields.
/// Equality, formatting, and rich-text instructions validate their shape in the DAG verifier.
pub fn infer_operator_type(
    types: &impl DagTypeTable,
    opcode: u8,
    operands: [Option<u16>; 3],
    [_, b, c]: [u16; 3],
) -> Option<u16> {
    if opcode == OP_KEYED_LOOKUP {
        let [Some(table), None, Some(key)] = operands else {
            return None;
        };
        let table = table & !NULLABLE_TYPE_BIT;
        if b != 0
            || types.kind(table) != Some(NominalTypeKind::KeyedTable)
            || types.child(table, 0)? != key
            || !public_discrete_key(types, key)
        {
            return None;
        }
        return Some(types.child(table, 1)? | NULLABLE_TYPE_BIT);
    }
    if opcode == OP_BOUNDED_LOOKUP
        && let [Some(list), None, Some(key)] = operands
    {
        return bounded_lookup_type(types, list, key, b);
    }
    let joined = operands
        .into_iter()
        .flatten()
        .try_fold(TAINT_PUBLIC, |joined, ty| {
            Some(join_taint(
                joined,
                taint_of_type_id(ty, &|ty| types.inherent(ty))?,
            ))
        })?;
    let result = match opcode {
        OP_KEY_CHORD if joined == TAINT_PUBLIC => {
            return key_chord_type(types, operands, c);
        }
        OP_EQ_NE_CMP => TY_BOOL_ID,
        OP_RICH_SPAN => TY_RICH_SPAN_ID,
        OP_BUILD_RICH_TEXT => TY_RICH_TEXT_ID,
        OP_FORMAT => TY_STRING_ID,
        OP_PURE_ARITH | OP_PURE_CLAMP | OP_PURE_COLOR_OP | OP_BUILD_GRADIENT
        | OP_CONSTRUCT_SIZE => {
            let inner = operands.map(|id| id.map(|ty| secret_inner(types, ty).unwrap_or(ty)));
            if joined == TAINT_CONTAINS_SECRET
                || operands
                    .into_iter()
                    .chain(inner)
                    .flatten()
                    .any(|ty| (ty & NULLABLE_TYPE_BIT) != 0)
            {
                return None;
            }
            match opcode {
                OP_PURE_ARITH if (ARITH_SIZE_MODE_BASE..=ARITH_SIZE_MODE_END).contains(&c) => {
                    if joined != TAINT_PUBLIC || !matches!(inner, [_, _, None]) {
                        return None;
                    }
                    return size_type(inner, b, c - ARITH_SIZE_MODE_BASE);
                }
                OP_PURE_ARITH => arithmetic_type(types, inner, b, c),
                OP_PURE_CLAMP => clamp_type(inner, c).filter(|&ty| {
                    ty != TY_SIZE_SPEC_ID || matches!(inner, [_, _, None]) || joined == TAINT_PUBLIC
                }),
                OP_PURE_COLOR_OP => color_type(types, inner, b, c),
                OP_BUILD_GRADIENT if joined == TAINT_PUBLIC => gradient_type(types, inner, b, c),
                OP_CONSTRUCT_SIZE if joined == TAINT_PUBLIC => size_type(inner, b, c),
                _ => None,
            }?
        }
        _ => return None,
    };
    let result = lift_result(types, result, joined)?;
    if matches!(opcode, OP_PURE_ARITH | OP_PURE_CLAMP | OP_PURE_COLOR_OP)
        && taint_of_type_id(result, &|ty| types.inherent(ty)) != Some(joined)
    {
        return None;
    }
    Some(result)
}

fn number(ty: u16) -> bool {
    matches!(ty, TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID)
}

fn dimension(ty: u16) -> bool {
    matches!(ty, TY_LENGTH_ID | TY_ANGLE_ID | TY_DURATION_ID)
}

fn arithmetic_type(
    types: &impl DagTypeTable,
    inputs: [Option<u16>; 3],
    b: u16,
    mode: u16,
) -> Option<u16> {
    if let Some(math) = crate::schema::MathIntrinsic::by_mode(mode) {
        let sig = math.signature;
        let valid = match inputs {
            [Some(a), None, None] => b == 0 && sig.arity() == 1 && sig.input_types().contains(&a),
            [Some(a), Some(arg), None] => {
                sig.arity() == 2 && [a, arg].iter().all(|ty| sig.input_types().contains(ty))
            }
            _ => false,
        };
        return valid.then_some(sig.return_type());
    }
    match (inputs, mode) {
        ([Some(TY_BOOL_ID), None, None], ARITH_NOT) if b == 0 => Some(TY_BOOL_ID),
        ([Some(a), None, None], ARITH_NEG | ARITH_ABS) if b == 0 && (number(a) || dimension(a)) => {
            Some(if mode == ARITH_NEG && a == TY_RATIO_ID {
                TY_NUMBER_ID
            } else {
                a
            })
        }
        ([Some(a), None, None], ARITH_ROUND | ARITH_FLOOR | ARITH_CEIL) if b == 0 && number(a) => {
            Some(if a == TY_INT_ID { a } else { TY_NUMBER_ID })
        }
        ([Some(a), None, None], ARITH_RATIO) if b == 0 && number(a) => Some(TY_RATIO_ID),
        ([Some(a), None, None], ARITH_NUMBER) if b == 0 && number(a) => Some(TY_NUMBER_ID),
        ([Some(a), None, None], ARITH_PCT) if b == 0 && number(a) => Some(TY_LENGTH_ID),
        ([Some(TY_LENGTH_ID), None, None], ARITH_LENGTH_TO_SIZE) if b == 0 => Some(TY_SIZE_SPEC_ID),
        ([Some(TY_LENGTH_ID | TY_SIZE_SPEC_ID), None, None], ARITH_LENGTH_TO_TRACK) if b == 0 => {
            Some(TY_TRACK_SIZE_ID)
        }
        ([Some(TY_STRING_ID), Some(TY_STRING_ID), None], ARITH_CONCAT) => Some(TY_STRING_ID),
        ([Some(a), Some(b), None], ARITH_LT | ARITH_LE | ARITH_GT | ARITH_GE)
            if (number(a) && number(b)) || (a == b && (dimension(a) || a == TY_U64_ID)) =>
        {
            Some(TY_BOOL_ID)
        }
        ([Some(a), Some(b), None], ARITH_ADD | ARITH_SUB | ARITH_MUL | ARITH_DIV | ARITH_REM) => {
            binary_math(a, b, mode)
        }
        ([Some(a), Some(b), None], ARITH_MIN | ARITH_MAX) => join_clamp_types(a, b),
        ([Some(pair), Some(value), None], ARITH_LERP | ARITH_INVERSE_LERP)
            if tuple_arity(types, pair, 2) =>
        {
            let a = types.child(pair, 0)?;
            let b = types.child(pair, 1)?;
            interpolation_type(a, b, value, mode)
        }
        ([Some(tuple), None, None], ARITH_REMAP) if b == 0 && tuple_arity(types, tuple, 5) => {
            let value = types.child(tuple, 0)?;
            let lo = types.child(tuple, 1)?;
            let hi = types.child(tuple, 2)?;
            interpolation_type(lo, hi, value, ARITH_INVERSE_LERP)?;
            interpolation_type(
                types.child(tuple, 3)?,
                types.child(tuple, 4)?,
                TY_NUMBER_ID,
                ARITH_LERP,
            )
        }
        _ => None,
    }
}

fn binary_math(a: u16, b: u16, mode: u16) -> Option<u16> {
    if number(a) && number(b) {
        return Some(if a == b && a == TY_INT_ID && mode != ARITH_DIV {
            TY_INT_ID
        } else {
            TY_NUMBER_ID
        });
    }
    if a == b && a == TY_U64_ID {
        return Some(TY_U64_ID);
    }
    match mode {
        ARITH_ADD | ARITH_SUB if a == b && dimension(a) => Some(a),
        ARITH_MUL | ARITH_DIV if dimension(a) && number(b) => Some(a),
        ARITH_MUL if number(a) && dimension(b) => Some(b),
        ARITH_DIV if a == b && dimension(a) => Some(TY_NUMBER_ID),
        _ => None,
    }
}

fn interpolation_type(a: u16, b: u16, value: u16, mode: u16) -> Option<u16> {
    let range = if a == b && dimension(a) {
        a
    } else if number(a) && number(b) {
        TY_NUMBER_ID
    } else {
        return None;
    };
    match mode {
        ARITH_LERP if number(value) => Some(range),
        ARITH_INVERSE_LERP if value == range || (range == TY_NUMBER_ID && number(value)) => {
            Some(TY_NUMBER_ID)
        }
        _ => None,
    }
}

/// Joins two exact operand types for min, max, or clamp.
pub fn join_clamp_types(a: u16, b: u16) -> Option<u16> {
    if a == b && (number(a) || dimension(a) || a == TY_SIZE_SPEC_ID) {
        Some(a)
    } else if number(a) && number(b) {
        Some(TY_NUMBER_ID)
    } else if matches!(
        (a, b),
        (TY_SIZE_SPEC_ID, TY_LENGTH_ID) | (TY_LENGTH_ID, TY_SIZE_SPEC_ID)
    ) {
        Some(TY_SIZE_SPEC_ID)
    } else {
        None
    }
}

fn clamp_type(operands: [Option<u16>; 3], c: u16) -> Option<u16> {
    match operands {
        [Some(a), Some(b), Some(c)] => join_clamp_types(join_clamp_types(a, b)?, c),
        [Some(a), Some(b), None] if matches!(c, ARITH_MIN | ARITH_MAX) => join_clamp_types(a, b),
        _ => None,
    }
}

fn tuple_arity(types: &impl DagTypeTable, ty: u16, count: u16) -> bool {
    (ty & NULLABLE_TYPE_BIT) == 0
        && types.kind(ty) == Some(NominalTypeKind::Tuple)
        && types.slot_count(ty) == Some(count)
}

fn key_chord_type(types: &impl DagTypeTable, operands: [Option<u16>; 3], mode: u16) -> Option<u16> {
    let [Some(TY_STRING_ID), Some(TY_BOOL_ID), speech] = operands else {
        return None;
    };
    if let Some(locale) = speech {
        // Speech takes (sequence separator, List<(logical name, translated name)>).
        let labels = types.child(locale, 1)?;
        let pair = types.child(labels, 0)?;
        if !tuple_arity(types, locale, 2)
            || types.child(locale, 0) != Some(TY_STRING_ID)
            || labels & NULLABLE_TYPE_BIT != 0
            || types.kind(labels) != Some(NominalTypeKind::List)
            || !tuple_arity(types, pair, 2)
            || (0..2).any(|slot| types.child(pair, slot) != Some(TY_STRING_ID))
        {
            return None;
        }
    } else if !matches!(mode, KEY_CHORD_CAPTION | KEY_CHORD_ARIA) {
        return None;
    }
    Some(TY_STRING_ID | NULLABLE_TYPE_BIT)
}

fn public_discrete_key(types: &impl DagTypeTable, key: u16) -> bool {
    matches!(key, TY_INT_ID | TY_U64_ID | TY_STRING_ID)
        || (key & NULLABLE_TYPE_BIT == 0
            && types.kind(key) == Some(NominalTypeKind::Enum)
            && types.inherent(key) == Some(TAINT_PUBLIC)
            && types.slot_count(key).is_some_and(|count| {
                count != 0 && (0..count).all(|slot| types.child(key, slot).is_none())
            }))
}

fn bounded_lookup_type(types: &impl DagTypeTable, list: u16, key: u16, field: u16) -> Option<u16> {
    if list & NULLABLE_TYPE_BIT != 0
        || types.kind(list) != Some(NominalTypeKind::List)
        || taint_of_type_id(list, &|ty| types.inherent(ty))? == TAINT_OUTER_SECRET
        || !public_discrete_key(types, key)
    {
        return None;
    }
    let element = types.child(list, 0)?;
    if field == LOOKUP_CONTAINS {
        return (element == key).then_some(TY_BOOL_ID);
    }
    (element & NULLABLE_TYPE_BIT == 0
        && types.kind(element) == Some(NominalTypeKind::Struct)
        && types.child(element, field) == Some(key))
    .then_some(element | NULLABLE_TYPE_BIT)
}

fn color_type(
    types: &impl DagTypeTable,
    operands: [Option<u16>; 3],
    b: u16,
    c: u16,
) -> Option<u16> {
    let valid = match (operands, c) {
        ([Some(TY_COLOR_ID), Some(alpha), None], COLOR_WITH_ALPHA) => number(alpha),
        ([Some(tuple), Some(alpha), None], COLOR_LINEAR_RGBA | COLOR_SRGBA) => {
            number(alpha)
                && tuple_arity(types, tuple, 3)
                && (0..3).all(|i| types.child(tuple, i).is_some_and(number))
        }
        ([Some(tuple), None, None], COLOR_LINEAR_RGBA | COLOR_SRGBA) if b == 0 => {
            tuple_arity(types, tuple, 4)
                && (0..4).all(|i| types.child(tuple, i).is_some_and(number))
        }
        // With three registers, c is the register index.
        ([Some(TY_COLOR_ID), Some(TY_COLOR_ID), Some(ratio)], _) => number(ratio),
        ([Some(l), Some(chroma), Some(hue)], _) => {
            number(l) && number(chroma) && (number(hue) || hue == TY_ANGLE_ID)
        }
        _ => false,
    };
    valid.then_some(TY_COLOR_ID)
}

fn gradient_type(
    types: &impl DagTypeTable,
    operands: [Option<u16>; 3],
    b: u16,
    c: u16,
) -> Option<u16> {
    let stops = |list| {
        (list & NULLABLE_TYPE_BIT) == 0
            && types.kind(list) == Some(NominalTypeKind::List)
            && types.child(list, 0).is_some_and(|stop| {
                tuple_arity(types, stop, 2)
                    && types.child(stop, 0) == Some(TY_COLOR_ID)
                    && types.child(stop, 1) == Some(TY_RATIO_ID)
            })
    };
    let center =
        |ty| tuple_arity(types, ty, 2) && (0..2).all(|i| types.child(ty, i) == Some(TY_RATIO_ID));
    let valid = match (operands, c) {
        ([Some(TY_ANGLE_ID), Some(list), None], GRADIENT_LINEAR) => stops(list),
        ([Some(list), None, None], GRADIENT_RADIAL | GRADIENT_CONIC) if b == 0 => stops(list),
        ([Some(list), Some(point), None], GRADIENT_RADIAL) => stops(list) && center(point),
        ([Some(list), Some(value), None], GRADIENT_CONIC) => {
            stops(list) && (value == TY_ANGLE_ID || center(value))
        }
        ([Some(list), Some(TY_ANGLE_ID), Some(point)], _) => stops(list) && center(point),
        _ => false,
    };
    valid.then_some(TY_GRADIENT_ID)
}

fn size_type(operands: [Option<u16>; 3], b: u16, mode: u16) -> Option<u16> {
    match (operands, mode) {
        ([Some(a), Some(b), Some(c)], _)
            if join_clamp_types(join_clamp_types(a, b)?, c)? == TY_SIZE_SPEC_ID =>
        {
            Some(TY_SIZE_SPEC_ID)
        }
        ([Some(n), None, None], SIZE_FR | SIZE_FLEX_FIT) if b == 0 && number(n) => {
            Some(TY_SIZE_SPEC_ID)
        }
        ([Some(n), None, None], SIZE_TRACK_FR) if b == 0 && number(n) => Some(TY_TRACK_SIZE_ID),
        ([Some(TY_TRACK_SIZE_ID), None, None], SIZE_AUTO_FILL | SIZE_AUTO_FIT) if b == 0 => {
            Some(TY_TRACK_SIZE_ID)
        }
        ([Some(TY_LENGTH_ID), None, None], SIZE_FIT_CONTENT) if b == 0 => Some(TY_TRACK_SIZE_ID),
        ([Some(TY_LENGTH_ID), None, None], SIZE_FROM_LENGTH) if b == 0 => Some(TY_SIZE_SPEC_ID),
        ([Some(a), Some(b), None], SIZE_MINMAX)
            if [a, b]
                .into_iter()
                .all(|ty| matches!(ty, TY_LENGTH_ID | TY_TRACK_SIZE_ID)) =>
        {
            Some(TY_TRACK_SIZE_ID)
        }
        ([Some(TY_INT_ID | TY_U64_ID), Some(TY_TRACK_SIZE_ID), None], SIZE_REPEAT) => {
            Some(TY_TRACK_SIZE_ID)
        }
        _ => None,
    }
}

/// Resolves a nominal child operand using bundle-local type metadata.
pub fn infer_child_type(
    types: &impl DagTypeTable,
    opcode: u8,
    ty: u16,
    b: u16,
    c: u16,
) -> Option<u16> {
    if (ty & NULLABLE_TYPE_BIT) != 0 {
        return None;
    }
    match opcode {
        OP_FIELD_OR_TUPLE_GET | OP_MAKE_COMPOSITE if c == 0 => types.child(ty, b),
        OP_INDEX_LIST if b == 0 && c == 0 && types.kind(ty) == Some(NominalTypeKind::List) => {
            types.child(ty, 0)
        }
        OP_LIST_LEN if b == 0 && c == 0 => {
            if let Some(inner) = secret_inner(types, ty) {
                if types.kind(inner) != Some(NominalTypeKind::List) {
                    return None;
                }
                lift_result(types, TY_INT_ID, TAINT_OUTER_SECRET)
            } else {
                (types.kind(ty) == Some(NominalTypeKind::List)).then_some(TY_INT_ID)
            }
        }
        OP_IS_VARIANT
            if c == 0
                && types.kind(ty) == Some(NominalTypeKind::Enum)
                && b < types.slot_count(ty)? =>
        {
            Some(types.child(ty, b).unwrap_or(TY_BOOL_ID))
        }
        OP_VARIANT_PAYLOAD_GET if types.kind(ty) == Some(NominalTypeKind::Enum) => {
            let payload = types.child(ty, b)?;
            if c == 0 {
                return Some(payload);
            }
            if (payload & NULLABLE_TYPE_BIT) != 0
                || !matches!(
                    types.kind(payload),
                    Some(NominalTypeKind::Struct | NominalTypeKind::Tuple)
                )
            {
                return None;
            }
            types.child(payload, c - 1)
        }
        _ => None,
    }
}

fn empty_composite_type(types: &impl DagTypeTable, ty: u16, slot: u16) -> Option<u16> {
    if (ty & NULLABLE_TYPE_BIT) != 0 {
        return None;
    }
    match types.kind(ty)? {
        NominalTypeKind::Enum
            if slot < types.slot_count(ty)? && types.child(ty, slot).is_none() =>
        {
            Some(ty)
        }
        NominalTypeKind::Struct | NominalTypeKind::Tuple | NominalTypeKind::List if slot == 0 => {
            Some(ty)
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
struct BranchFrame {
    branch_idx: u16,
    then_end: usize,
    merge_idx: usize,
    saved_live: [u64; 4],
    then_result_live: [u64; 4],
}

#[inline]
fn bit_is_set(mask: &[u64; 4], idx: usize) -> bool {
    mask.get(idx >> 6)
        .is_some_and(|word| (*word & (1u64 << (idx & 63))) != 0)
}

#[inline]
fn bit_set(mask: &mut [u64; 4], idx: usize) {
    if let Some(word) = mask.get_mut(idx >> 6) {
        *word |= 1u64 << (idx & 63);
    }
}

/// Verifies the zero-orphan `0x0D FlatExprDag` header and directory and returns `(dag_count, ops_byte_offset)`.
pub fn verify_flat_expr_dag_directory(
    sec: &[u8],
    role: BundleRole,
) -> Result<(usize, usize), LoadError> {
    if sec.len() < DAG_HEADER_LEN {
        return Err(LoadError::InvalidExprDagTopology);
    }
    let r = SafeBytes(sec);
    let dag_count = r.u32_le(0).ok_or(LoadError::InvalidExprDagTopology)? as usize;
    let total_ops = r.u32_le(4).ok_or(LoadError::InvalidExprDagTopology)? as usize;
    if r.u32_le(8) != Some(0) || r.u32_le(12) != Some(0) || dag_count == 0 {
        return Err(LoadError::InvalidExprDagTopology);
    }
    let dir_bytes = dag_count
        .checked_mul(DAG_DESCRIPTOR_LEN)
        .ok_or(LoadError::InvalidExprDagTopology)?;
    let ops_bytes = total_ops
        .checked_mul(OP_BYTES)
        .ok_or(LoadError::InvalidExprDagTopology)?;
    let expected_len = DAG_HEADER_LEN
        .checked_add(dir_bytes)
        .and_then(|v| v.checked_add(ops_bytes))
        .ok_or(LoadError::InvalidExprDagTopology)?;
    if expected_len != sec.len() {
        return Err(LoadError::InvalidExprDagTopology);
    }
    let mut cursor: usize = 0;
    for k in 0..dag_count {
        let off = DAG_HEADER_LEN + k * DAG_DESCRIPTOR_LEN;
        let op_off = r.u32_le(off).ok_or(LoadError::InvalidExprDagTopology)? as usize;
        let op_len = r.u16_le(off + 4).ok_or(LoadError::InvalidExprDagTopology)? as usize;
        let exp_taint = r.u8_at(off + 8).ok_or(LoadError::InvalidExprDagTopology)?;
        let owner_raw = r.u8_at(off + 9).ok_or(LoadError::InvalidExprDagTopology)?;
        let is_mod_owner = owner_raw == (DagOwnerKind::ModOverride as u8)
            || owner_raw == (DagOwnerKind::ModSkin as u8);
        if owner_raw > (DagOwnerKind::ModSkin as u8) || (role == BundleRole::Mod) != is_mod_owner {
            return Err(LoadError::ModForbiddenBinarySection);
        }
        if op_off != cursor || op_len == 0 || op_len > MAX_DAG_LEN || exp_taint > TAINT_OUTER_SECRET
        {
            return Err(LoadError::InvalidExprDagTopology);
        }
        if (role == BundleRole::Mod || owner_raw == DagOwnerKind::AppSkin as u8)
            && exp_taint != TAINT_PUBLIC
        {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        cursor = cursor
            .checked_add(op_len)
            .ok_or(LoadError::InvalidExprDagTopology)?;
    }
    if cursor != total_ops {
        return Err(LoadError::InvalidExprDagTopology);
    }
    Ok((dag_count, DAG_HEADER_LEN + dir_bytes))
}

/// The role, owner policy, and exact result declared for an ABI v1 expression.
#[derive(Debug, Clone, Copy)]
pub struct DagVerification {
    pub role: BundleRole,
    pub owner_kind: DagOwnerKind,
    pub allow_mod_hdr_headroom: bool,
    pub expected_result_ty_id: u16,
    pub expected_result_taint: u8,
}

/// Verifies one `0x0D FlatExprDag` instruction sequence in `O(N)` and returns
/// exact register types in instruction order. Branch markers have type Bool.
/// The resolvers supply bundle-local constants, sources, and catalog signatures.
pub fn verify_single_flat_expr_dag(
    raw_ops: &[u8],
    config: DagVerification,
    types: &impl DagTypeTable,
    source_ty_of: impl Fn(u8, u16, u16) -> Option<u16>,
    i18n_ty_of: impl Fn(u16, [Option<u16>; 3], u16, u16) -> Option<u16>,
) -> Result<[u16; MAX_DAG_LEN], LoadError> {
    let DagVerification {
        role,
        owner_kind,
        allow_mod_hdr_headroom,
        expected_result_ty_id,
        expected_result_taint,
    } = config;
    let nominal_inherent_taint_of = |ty| types.inherent(ty);
    let unwrap_secret_of = |ty| secret_inner(types, ty);
    let child_ty_of = |op, ty, b, c| infer_child_type(types, op, ty, b, c);
    if raw_ops.is_empty()
        || !raw_ops.len().is_multiple_of(OP_BYTES)
        || (raw_ops.len() / OP_BYTES) > MAX_DAG_LEN
    {
        return Err(LoadError::InvalidExprDagTopology);
    }
    let is_mod_owner = matches!(
        owner_kind,
        DagOwnerKind::ModOverride | DagOwnerKind::ModSkin
    );
    if (role == BundleRole::Mod) != is_mod_owner {
        return Err(LoadError::ModForbiddenBinarySection);
    }
    if matches!(
        owner_kind,
        DagOwnerKind::ModOverride | DagOwnerKind::ModSkin | DagOwnerKind::AppSkin
    ) && expected_result_taint != TAINT_PUBLIC
    {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }

    // Dual-layer nullability predicate: catches both outer T? and inner-nullable Secret<T?> (SecretWrap(T | 0x8000))
    let is_any_nullable = |t: u16| {
        (t & NULLABLE_TYPE_BIT) != 0
            || matches!(unwrap_secret_of(t), Some(inner) if (inner & NULLABLE_TYPE_BIT) != 0)
    };

    let count = raw_ops.len() / OP_BYTES;
    let reader = SafeBytes(raw_ops);
    let mut reg_type_id = [TY_BOOL_ID; MAX_DAG_LEN];
    let mut live_mask = [0u64; 4];
    let mut branch_stack = [BranchFrame::default(); MAX_BRANCH_DEPTH];
    let mut branch_sp: usize = 0;

    for idx in 0..count {
        if let Some(top) = branch_sp
            .checked_sub(1)
            .and_then(|top_idx| branch_stack.get_mut(top_idx))
            && idx == top.then_end.saturating_add(1)
        {
            top.then_result_live = live_mask;
            live_mask = top.saved_live;
        }

        let base = idx * OP_BYTES;
        let opcode = reader
            .u8_at(base)
            .ok_or(LoadError::InvalidExprDagTopology)?;
        let flags = reader
            .u8_at(base + 1)
            .ok_or(LoadError::InvalidExprDagTopology)?;
        let arg_a = reader
            .u16_le(base + 2)
            .ok_or(LoadError::InvalidExprDagTopology)?;
        let arg_b = reader
            .u16_le(base + 4)
            .ok_or(LoadError::InvalidExprDagTopology)?;
        let arg_c = reader
            .u16_le(base + 6)
            .ok_or(LoadError::InvalidExprDagTopology)?;

        let is_pure_op = (OP_CONST_SCALAR..=OP_VARIANT_PAYLOAD_GET).contains(&opcode)
            || opcode == OP_KEYED_LOOKUP;
        let is_app_op = (OP_LOAD_PARAM..=OP_KEY_CHORD).contains(&opcode);
        match owner_kind {
            DagOwnerKind::ModOverride => {
                if !is_pure_op {
                    return Err(LoadError::ModForbiddenBinarySection);
                }
            }
            DagOwnerKind::ModSkin => {
                if !is_pure_op && opcode != OP_LOAD_PARAM {
                    return Err(LoadError::ModForbiddenBinarySection);
                }
            }
            DagOwnerKind::AppSkin => {
                if !is_pure_op && opcode != OP_LOAD_PARAM {
                    return Err(LoadError::InvalidExprDagTopology);
                }
            }
            DagOwnerKind::AppComponent => {
                if !is_pure_op && !is_app_op {
                    return Err(LoadError::InvalidExprDagTopology);
                }
            }
        }

        let a_is_reg = (flags & REG_A) != 0;
        let b_is_reg = (flags & REG_B) != 0;
        let c_is_reg = (flags & REG_C) != 0;
        let out_coarse_ty = (flags >> COARSE_TYPE_SHIFT) & COARSE_TYPE_MASK;
        let out_nullable = (flags & NULLABLE_RESULT) != 0;

        let at_merge = branch_sp
            .checked_sub(1)
            .and_then(|top_idx| branch_stack.get(top_idx))
            .is_some_and(|frame| idx == frame.merge_idx);
        if at_merge != (opcode == OP_PHI_MERGE) {
            return Err(LoadError::InvalidExprDagTopology);
        }
        if opcode == OP_PHI_MERGE {
            let frame = branch_sp
                .checked_sub(1)
                .and_then(|top_idx| branch_stack.get(top_idx))
                .copied()
                .ok_or(LoadError::InvalidExprDagTopology)?;
            if !a_is_reg || !b_is_reg || c_is_reg || arg_c != frame.branch_idx {
                return Err(LoadError::InvalidExprDagTopology);
            }
            let (ta, tb) = (arg_a as usize, arg_b as usize);
            if ta >= idx
                || tb >= idx
                || !bit_is_set(&frame.then_result_live, ta)
                || !bit_is_set(&live_mask, tb)
            {
                return Err(LoadError::InvalidExprDagTopology);
            }
            let ty_ta = *reg_type_id
                .get(ta)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            let ty_tb = *reg_type_id
                .get(tb)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            let merged_ty =
                merge_branch_types(ty_ta, ty_tb).ok_or(LoadError::InvalidExprDagTopology)?;
            taint_of_type_id(merged_ty, &nominal_inherent_taint_of)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            if types.coarse(merged_ty) != Some(out_coarse_ty)
                || ((merged_ty & NULLABLE_TYPE_BIT) != 0) != out_nullable
            {
                return Err(LoadError::InvalidExprDagTopology);
            }
            branch_sp -= 1;
            live_mask = frame.saved_live;
            *reg_type_id
                .get_mut(idx)
                .ok_or(LoadError::InvalidExprDagTopology)? = merged_ty;
            bit_set(&mut live_mask, idx);
            continue;
        }

        let fetch_live = |is_reg: bool, r_idx: u16| -> Result<(Option<u16>, u8), LoadError> {
            if !is_reg {
                return Ok((None, TAINT_PUBLIC));
            }
            let u = r_idx as usize;
            if u >= idx || !bit_is_set(&live_mask, u) {
                return Err(LoadError::InvalidExprDagTopology);
            }
            let ty = *reg_type_id
                .get(u)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            let taint = taint_of_type_id(ty, &nominal_inherent_taint_of)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            Ok((Some(ty), taint))
        };
        let (ty_a, taint_a) = fetch_live(a_is_reg, arg_a)?;
        let (ty_b, taint_b) = fetch_live(b_is_reg, arg_b)?;
        let (ty_c, taint_c) = fetch_live(c_is_reg, arg_c)?;

        if opcode == OP_BRANCH_FALSE {
            if !a_is_reg
                || b_is_reg
                || c_is_reg
                || out_coarse_ty != 0
                || out_nullable
                || ty_a != Some(TY_BOOL_ID)
                || taint_a != TAINT_PUBLIC
                || arg_b == 0
                || arg_c == 0
                || branch_sp >= MAX_BRANCH_DEPTH
            {
                return Err(LoadError::InvalidExprDagTopology);
            }
            let then_end = idx
                .checked_add(arg_b as usize)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            let merge_idx = then_end
                .checked_add(arg_c as usize)
                .and_then(|v| v.checked_add(1))
                .ok_or(LoadError::InvalidExprDagTopology)?;
            if merge_idx >= count {
                return Err(LoadError::InvalidExprDagTopology);
            }
            if let Some(&parent) = branch_sp
                .checked_sub(1)
                .and_then(|top_idx| branch_stack.get(top_idx))
            {
                let parent_limit = if idx <= parent.then_end {
                    parent.then_end
                } else {
                    parent.merge_idx - 1
                };
                if merge_idx > parent_limit {
                    return Err(LoadError::InvalidExprDagTopology);
                }
            }
            let slot = branch_stack
                .get_mut(branch_sp)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            *slot = BranchFrame {
                branch_idx: idx as u16,
                then_end,
                merge_idx,
                saved_live: live_mask,
                then_result_live: [0u64; 4],
            };
            branch_sp += 1;
            continue;
        }

        let joined_taint = join_taint(join_taint(taint_a, taint_b), taint_c);
        let computed_ty_id = match opcode {
            OP_CONST_SCALAR => {
                if a_is_reg || b_is_reg || c_is_reg || arg_b != 0 || arg_c != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                let res_ty =
                    source_ty_of(opcode, arg_a, 0).ok_or(LoadError::InvalidExprDagTopology)?;
                if taint_of_type_id(res_ty, &nominal_inherent_taint_of) != Some(TAINT_PUBLIC) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                res_ty
            }
            OP_CONST_COLOR => {
                if a_is_reg || b_is_reg || c_is_reg || arg_b != 0 || arg_c != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                if source_ty_of(opcode, arg_a, 0) != Some(TY_COLOR_ID) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_COLOR_ID
            }
            OP_LOAD_PSEUDO_STATE => {
                if a_is_reg || b_is_reg || c_is_reg || (role == BundleRole::Mod && arg_c != 0) {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                crate::rom_abi::PseudoStateMask::from_split_u16(arg_a, arg_b)?;
                TY_BOOL_ID
            }
            OP_LOAD_TOKEN => {
                if a_is_reg || b_is_reg || c_is_reg || arg_c != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                // The two accessibility preferences are public style inputs. HDR
                // remains grant-controlled and all other environment slots stay private.
                if role == BundleRole::Mod
                    && !mod_allows_token_load(arg_a, arg_b, allow_mod_hdr_headroom)
                {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                let ty =
                    source_ty_of(opcode, arg_a, arg_b).ok_or(LoadError::InvalidExprDagTopology)?;
                if arg_a == 1
                    && !crate::AuthoringSchema::QUERY_FIELDS.iter().any(|field| {
                        field.root == crate::QueryRoot::Env
                            && field.slot == arg_b
                            && field.type_id == ty
                    })
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                ty
            }
            OP_LOAD_EXTERN | OP_LOAD_STATE | OP_LOAD_PARAM | OP_LOAD_CONTEXT
            | OP_LOAD_CONTAINER => {
                if a_is_reg || b_is_reg || c_is_reg || arg_b != 0 || arg_c != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                source_ty_of(opcode, arg_a, 0).ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_LOAD_SCROLL_PROGRESS | OP_LOAD_SCROLL_CAN_SCROLL => {
                let ty = if opcode == OP_LOAD_SCROLL_PROGRESS {
                    TY_RATIO_ID
                } else {
                    TY_BOOL_ID
                };
                if role != BundleRole::App
                    || a_is_reg
                    || b_is_reg
                    || c_is_reg
                    || arg_a > 1
                    || arg_b != 0
                    || arg_c != 0
                    || source_ty_of(opcode, arg_a, 0) != Some(ty)
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                ty
            }
            OP_SELECT => {
                let (Some(ta), Some(tb)) = (ty_a, ty_b) else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if ty_c != Some(TY_BOOL_ID) || taint_c != TAINT_PUBLIC {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                merge_branch_types(ta, tb).ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_IS_NULL => {
                let Some(ta) = ty_a else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if b_is_reg
                    || c_is_reg
                    || arg_b != 0
                    || arg_c != 0
                    || (ta & NULLABLE_TYPE_BIT) == 0
                    || taint_a == TAINT_OUTER_SECRET
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_BOOL_ID
            }
            OP_EQ_NE_CMP => {
                let (Some(ta), Some(tb)) = (ty_a, ty_b) else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if c_is_reg || arg_c > 1 || ta == TY_NULL_LITERAL || tb == TY_NULL_LITERAL {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                // Double-strip NULLABLE_TYPE_BIT (supports RowKey==RowKey?, Secret<Int>?==Int, and Secret<Int?>==Int)
                let strip_base = |t: u16| {
                    let s1 = t & !NULLABLE_TYPE_BIT;
                    unwrap_secret_of(s1).unwrap_or(s1) & !NULLABLE_TYPE_BIT
                };
                if strip_base(ta) != strip_base(tb) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                lift_result(types, TY_BOOL_ID, joined_taint)
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_FIELD_OR_TUPLE_GET => {
                let obj_ty = ty_a
                    .filter(|&id| !b_is_reg && !c_is_reg && (id & NULLABLE_TYPE_BIT) == 0)
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if taint_a == TAINT_OUTER_SECRET {
                    // Natively supports Secret<Struct>.field and branchless Secret<Struct?>?.field (automatic E506 monadic flattening)
                    let inner_obj =
                        unwrap_secret_of(obj_ty).ok_or(LoadError::InvalidExprDagTopology)?;
                    let inner_nullable = (inner_obj & NULLABLE_TYPE_BIT) != 0;
                    let base_struct = inner_obj & !NULLABLE_TYPE_BIT;
                    if !matches!(
                        types.kind(base_struct),
                        Some(NominalTypeKind::Struct | NominalTypeKind::Tuple)
                    ) {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    let raw_field_ty = child_ty_of(opcode, base_struct, arg_b, 0)
                        .ok_or(LoadError::InvalidExprDagTopology)?;
                    let flat_field = unwrap_secret_of(raw_field_ty & !NULLABLE_TYPE_BIT)
                        .map(|u| u | (raw_field_ty & NULLABLE_TYPE_BIT))
                        .unwrap_or(raw_field_ty);
                    let expected_inner = if inner_nullable {
                        flat_field | NULLABLE_TYPE_BIT
                    } else {
                        flat_field
                    };
                    if arg_c == 0
                        || (arg_c & NULLABLE_TYPE_BIT) != 0
                        || unwrap_secret_of(arg_c) != Some(expected_inner)
                    {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    arg_c
                } else {
                    if arg_c != 0
                        || !matches!(
                            types.kind(obj_ty),
                            Some(NominalTypeKind::Struct | NominalTypeKind::Tuple)
                        )
                    {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    child_ty_of(opcode, obj_ty, arg_b, 0)
                        .ok_or(LoadError::InvalidExprDagTopology)?
                }
            }
            OP_UNWRAP_OPT => {
                let opt_ty = ty_a
                    .filter(|&id| {
                        !b_is_reg
                            && !c_is_reg
                            && arg_b == 0
                            && arg_c == 0
                            && (id & NULLABLE_TYPE_BIT) != 0
                            && id != TY_NULL_LITERAL
                    })
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if taint_a == TAINT_OUTER_SECRET {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                let base_ty = opt_ty & !NULLABLE_TYPE_BIT;
                taint_of_type_id(base_ty, &nominal_inherent_taint_of)
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                base_ty
            }
            OP_MAKE_COMPOSITE => {
                // 4 legal forms, all enforcing exact per-slot type_assignable_to_slot;
                // Enum restricted exclusively to immutable single-op Forms 1/2 (full u16 variant); Forms 3/4 forbid Enum:
                let comp_ty = match (a_is_reg, b_is_reg, c_is_reg) {
                    (false, false, false) => {
                        if arg_c != 0 {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                        empty_composite_type(types, arg_a, arg_b)
                            .ok_or(LoadError::InvalidExprDagTopology)?
                    }
                    (false, true, false) => {
                        let Some(tb) = ty_b else {
                            return Err(LoadError::InvalidExprDagTopology);
                        };
                        match types.kind(arg_a) {
                            Some(NominalTypeKind::Enum) => {
                                let slot_ty = child_ty_of(OP_VARIANT_PAYLOAD_GET, arg_a, arg_c, 0)
                                    .ok_or(LoadError::InvalidExprDagTopology)?;
                                if !type_assignable_to_slot(tb, slot_ty) {
                                    return Err(LoadError::InvalidExprDagTopology);
                                }
                            }
                            Some(
                                NominalTypeKind::Struct
                                | NominalTypeKind::Tuple
                                | NominalTypeKind::List,
                            ) => {
                                let slot_ty = child_ty_of(opcode, arg_a, arg_c, 0)
                                    .ok_or(LoadError::InvalidExprDagTopology)?;
                                if !type_assignable_to_slot(tb, slot_ty) {
                                    return Err(LoadError::InvalidExprDagTopology);
                                }
                            }
                            _ => return Err(LoadError::InvalidExprDagTopology),
                        }
                        arg_a
                    }
                    (false, true, true) => {
                        let (Some(tb), Some(tc)) = (ty_b, ty_c) else {
                            return Err(LoadError::InvalidExprDagTopology);
                        };
                        if !matches!(
                            types.kind(arg_a),
                            Some(
                                NominalTypeKind::Struct
                                    | NominalTypeKind::Tuple
                                    | NominalTypeKind::List
                            )
                        ) {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                        let slot0 = child_ty_of(opcode, arg_a, 0, 0)
                            .ok_or(LoadError::InvalidExprDagTopology)?;
                        let slot1 = child_ty_of(opcode, arg_a, 1, 0)
                            .ok_or(LoadError::InvalidExprDagTopology)?;
                        if !type_assignable_to_slot(tb, slot0)
                            || !type_assignable_to_slot(tc, slot1)
                        {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                        arg_a
                    }
                    (true, true, false) => {
                        let (Some(ta), Some(tb)) = (ty_a, ty_b) else {
                            return Err(LoadError::InvalidExprDagTopology);
                        };
                        if (ta & NULLABLE_TYPE_BIT) != 0
                            || taint_a == TAINT_OUTER_SECRET
                            || !matches!(
                                types.kind(ta),
                                Some(
                                    NominalTypeKind::Struct
                                        | NominalTypeKind::Tuple
                                        | NominalTypeKind::List
                                )
                            )
                        {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                        let slot_ty = child_ty_of(opcode, ta, arg_c, 0)
                            .ok_or(LoadError::InvalidExprDagTopology)?;
                        if !type_assignable_to_slot(tb, slot_ty) {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                        ta
                    }
                    _ => return Err(LoadError::InvalidExprDagTopology),
                };
                if (comp_ty & NULLABLE_TYPE_BIT) != 0
                    || comp_ty < FIRST_NOMINAL_TYPE_ID
                    || unwrap_secret_of(comp_ty).is_some()
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                let ct = taint_of_type_id(comp_ty, &nominal_inherent_taint_of)
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if joined_taint != TAINT_PUBLIC && ct == TAINT_PUBLIC {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                comp_ty
            }
            OP_LIST_LEN => {
                let list_ty = ty_a
                    .filter(|&id| {
                        !b_is_reg
                            && !c_is_reg
                            && arg_b == 0
                            && arg_c == 0
                            && !is_any_nullable(id)
                            && id >= FIRST_NOMINAL_TYPE_ID
                    })
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                let list_base = unwrap_secret_of(list_ty).unwrap_or(list_ty);
                if types.kind(list_base) != Some(NominalTypeKind::List) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                let res_ty =
                    child_ty_of(opcode, list_ty, 0, 0).ok_or(LoadError::InvalidExprDagTopology)?;
                let rt = taint_of_type_id(res_ty, &nominal_inherent_taint_of)
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if taint_a == TAINT_OUTER_SECRET {
                    if (res_ty & NULLABLE_TYPE_BIT) != 0
                        || unwrap_secret_of(res_ty) != Some(TY_INT_ID)
                        || rt != TAINT_OUTER_SECRET
                    {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                } else if res_ty != TY_INT_ID {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                res_ty
            }
            OP_IS_VARIANT => {
                let enum_ty = ty_a
                    .filter(|&id| {
                        !b_is_reg
                            && !c_is_reg
                            && arg_c == 0
                            && (id & NULLABLE_TYPE_BIT) == 0
                            && id >= FIRST_NOMINAL_TYPE_ID
                    })
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if taint_a == TAINT_OUTER_SECRET
                    || types.kind(enum_ty) != Some(NominalTypeKind::Enum)
                    || child_ty_of(opcode, enum_ty, arg_b, 0).is_none()
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_BOOL_ID
            }
            OP_VARIANT_PAYLOAD_GET => {
                let enum_ty = ty_a
                    .filter(|&id| {
                        !b_is_reg
                            && !c_is_reg
                            && (id & NULLABLE_TYPE_BIT) == 0
                            && id >= FIRST_NOMINAL_TYPE_ID
                    })
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if taint_a == TAINT_OUTER_SECRET
                    || types.kind(enum_ty) != Some(NominalTypeKind::Enum)
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                child_ty_of(opcode, enum_ty, arg_b, arg_c)
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_INDEX_LIST => {
                let list_ty = ty_a
                    .filter(|&id| {
                        b_is_reg
                            && !c_is_reg
                            && arg_c == 0
                            && (id & NULLABLE_TYPE_BIT) == 0
                            && id >= FIRST_NOMINAL_TYPE_ID
                    })
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if !matches!(ty_b, Some(TY_INT_ID | TY_U64_ID))
                    || taint_a == TAINT_OUTER_SECRET
                    || taint_b != TAINT_PUBLIC
                    || types.kind(list_ty) != Some(NominalTypeKind::List)
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                child_ty_of(opcode, list_ty, 0, 0).ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_IS_PROVIDED => {
                if a_is_reg
                    || b_is_reg
                    || c_is_reg
                    || arg_c != 0
                    || source_ty_of(opcode, arg_a, arg_b).is_none()
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_BOOL_ID
            }
            OP_RICH_SPAN => {
                let Some(ta) = ty_a else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                let inner_a = unwrap_secret_of(ta).unwrap_or(ta);
                if (ta & NULLABLE_TYPE_BIT) != 0
                    || (inner_a != TY_STRING_ID && inner_a != TY_RICH_SPAN_ID)
                    || (!b_is_reg && arg_b != 0)
                    || (!c_is_reg && arg_c != 0)
                    || taint_b != TAINT_PUBLIC
                    || taint_c != TAINT_PUBLIC
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                lift_result(types, TY_RICH_SPAN_ID, joined_taint)
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_BUILD_RICH_TEXT => {
                if a_is_reg && !b_is_reg && !c_is_reg {
                    let Some(ta) = ty_a else {
                        return Err(LoadError::InvalidExprDagTopology);
                    };
                    if arg_b != 0 || arg_c != 0 || is_any_nullable(ta) {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    let list_ty = unwrap_secret_of(ta).unwrap_or(ta);
                    if types.kind(list_ty) != Some(NominalTypeKind::List) {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    let elem_ty = child_ty_of(OP_INDEX_LIST, list_ty, 0, 0)
                        .ok_or(LoadError::InvalidExprDagTopology)?;
                    let elem_inner = unwrap_secret_of(elem_ty).unwrap_or(elem_ty);
                    if (elem_ty & NULLABLE_TYPE_BIT) != 0 || elem_inner != TY_RICH_SPAN_ID {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                } else if b_is_reg {
                    if let Some(ta) = ty_a {
                        let inner_a = unwrap_secret_of(ta).unwrap_or(ta);
                        if (ta & NULLABLE_TYPE_BIT) != 0 || inner_a != TY_RICH_TEXT_ID {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                    } else if arg_a != 0 {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    let Some(tb) = ty_b else {
                        return Err(LoadError::InvalidExprDagTopology);
                    };
                    let inner_b = unwrap_secret_of(tb).unwrap_or(tb);
                    if (tb & NULLABLE_TYPE_BIT) != 0 || inner_b != TY_RICH_SPAN_ID {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    if let Some(tc) = ty_c {
                        let inner_c = unwrap_secret_of(tc).unwrap_or(tc);
                        if (tc & NULLABLE_TYPE_BIT) != 0 || inner_c != TY_RICH_SPAN_ID {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                    } else if arg_c != 0 {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                } else {
                    return Err(LoadError::InvalidExprDagTopology);
                }

                lift_result(types, TY_RICH_TEXT_ID, joined_taint)
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_WRAP_SECRET => {
                let Some(ta) = ty_a else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if b_is_reg
                    || c_is_reg
                    || arg_c != 0
                    || ta == TY_NULL_LITERAL
                    || taint_a == TAINT_OUTER_SECRET
                    || (arg_b & NULLABLE_TYPE_BIT) != 0
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                let expected_inner = unwrap_secret_of(ta & !NULLABLE_TYPE_BIT)
                    .map(|u| u | (ta & NULLABLE_TYPE_BIT))
                    .unwrap_or(ta);
                if unwrap_secret_of(arg_b) != Some(expected_inner) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                arg_b
            }
            OP_FORMAT => {
                let Some(tb) = ty_b else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if c_is_reg || (tb & NULLABLE_TYPE_BIT) != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                if let Some(ta) = ty_a {
                    let inner_a = unwrap_secret_of(ta).unwrap_or(ta);
                    if (ta & NULLABLE_TYPE_BIT) != 0 || inner_a != TY_STRING_ID {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                } else if arg_a != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                let inner_b = unwrap_secret_of(tb).unwrap_or(tb);
                if !matches!(
                    inner_b,
                    TY_STRING_ID | TY_INT_ID | TY_U64_ID | TY_NUMBER_ID | TY_RATIO_ID | TY_BOOL_ID
                ) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                if arg_c != 0 {
                    let prec = arg_c & FMT_PRECISION_MASK;
                    if (arg_c & !(FMT_PRECISION_MASK | FMT_PRECISION_FLAG)) != 0
                        || (arg_c & FMT_PRECISION_FLAG) == 0
                        || prec > FMT_MAX_PRECISION
                        || !matches!(inner_b, TY_NUMBER_ID | TY_RATIO_ID)
                    {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                }
                lift_result(types, TY_STRING_ID, joined_taint)
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_PURE_ARITH | OP_PURE_CLAMP | OP_PURE_COLOR_OP | OP_BUILD_GRADIENT
            | OP_CONSTRUCT_SIZE | OP_KEY_CHORD | OP_KEYED_LOOKUP => {
                infer_operator_type(types, opcode, [ty_a, ty_b, ty_c], [arg_a, arg_b, arg_c])
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_LOAD_I18N => {
                if joined_taint != TAINT_PUBLIC
                    || a_is_reg
                    || (!b_is_reg && arg_b != 0)
                    || (!c_is_reg && arg_c != 0)
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                i18n_ty_of(arg_a, [ty_a, ty_b, ty_c], arg_b, arg_c)
                    .filter(|&ty| matches!(ty, TY_STRING_ID | TY_RICH_TEXT_ID))
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            _ => return Err(LoadError::InvalidExprDagTopology),
        };

        let computed_taint = taint_of_type_id(computed_ty_id, &nominal_inherent_taint_of)
            .ok_or(LoadError::InvalidExprDagTopology)?;
        if is_mod_owner && computed_taint != TAINT_PUBLIC {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        if types.coarse(computed_ty_id) != Some(out_coarse_ty)
            || ((computed_ty_id & NULLABLE_TYPE_BIT) != 0) != out_nullable
        {
            return Err(LoadError::InvalidExprDagTopology);
        }
        *reg_type_id
            .get_mut(idx)
            .ok_or(LoadError::InvalidExprDagTopology)? = computed_ty_id;
        bit_set(&mut live_mask, idx);
    }

    let last_idx = count
        .checked_sub(1)
        .ok_or(LoadError::InvalidExprDagTopology)?;
    let last_ty = *reg_type_id
        .get(last_idx)
        .ok_or(LoadError::InvalidExprDagTopology)?;
    let final_taint = taint_of_type_id(last_ty, &nominal_inherent_taint_of)
        .ok_or(LoadError::InvalidExprDagTopology)?;
    if branch_sp != 0
        || !bit_is_set(&live_mask, last_idx)
        || last_ty != expected_result_ty_id
        || final_taint != expected_result_taint
    {
        return Err(LoadError::InvalidExprDagTopology);
    }
    Ok(reg_type_id)
}
