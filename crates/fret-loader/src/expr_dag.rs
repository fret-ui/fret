use crate::container::BundleRole;
use crate::error::{LoadError, SafeBytes};
use crate::type_table::{
    FIRST_NOMINAL_TYPE_ID, NULLABLE_TYPE_BIT, NominalTypeKind, TY_ANGLE_ID, TY_BOOL_ID,
    TY_COLOR_ID, TY_DURATION_ID, TY_GRADIENT_ID, TY_INT_ID, TY_LENGTH_ID, TY_NULL_LITERAL,
    TY_NUMBER_ID, TY_RATIO_ID, TY_RICH_SPAN_ID, TY_RICH_TEXT_ID, TY_SIZE_SPEC_ID, TY_STRING_ID,
    TY_TRACK_SIZE_ID, TY_U64_ID, is_valid_builtin_base, merge_branch_types,
    type_assignable_to_slot,
};

/// Program owner used to select the permitted opcode set.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DagOwnerKind {
    /// Application template with component data access.
    AppComponent = 0,
    /// Visual rules owned by the application.
    AppSkin = 1,
    /// Restricted program for a Mod part override.
    ModOverride = 2,
    /// Visual rules supplied by a Mod.
    ModSkin = 3,
}

impl DagOwnerKind {
    /// Decodes a directory owner tag, rejecting unknown values.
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

/// Permission needed by a Mod to read a host environment field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvSlotPolicy {
    /// Accessibility input available to all skins.
    Public,
    /// Display capability requiring the host HDR grant.
    Hdr,
    /// Host-only information.
    Private,
}

/// Mod permissions indexed by the ABI slot in the reserved environment schema.
pub const ENV_SLOT_MOD_POLICIES: [EnvSlotPolicy; 9] = [
    EnvSlotPolicy::Hdr,     // hdr_headroom
    EnvSlotPolicy::Hdr,     // sdr_white_scale
    EnvSlotPolicy::Public,  // prefers_reduced_motion
    EnvSlotPolicy::Public,  // prefers_high_contrast
    EnvSlotPolicy::Private, // pointer_coarse
    EnvSlotPolicy::Private, // keyboard_inset_bottom
    EnvSlotPolicy::Public,  // prefers_reduced_transparency
    EnvSlotPolicy::Public,  // color_scheme
    EnvSlotPolicy::Private, // shortcut_uses_command
];

/// Whether reusing a verified token load requires the receiving host's HDR grant.
pub fn mod_token_requires_hdr(schema: u16, slot: u16) -> bool {
    schema == 1 && ENV_SLOT_MOD_POLICIES.get(usize::from(slot)) == Some(&EnvSlotPolicy::Hdr)
}

/// Returns whether a Mod may read the given token address.
pub const fn mod_allows_token_load(schema: u16, slot: u16, hdr_granted: bool) -> bool {
    match (schema, slot) {
        (0, _) => false,
        (1, slot) => match ENV_SLOT_MOD_POLICIES.split_at_checked(slot as usize) {
            Some((_, [EnvSlotPolicy::Public, ..])) => true,
            Some((_, [EnvSlotPolicy::Hdr, ..])) => hdr_granted,
            Some((_, [EnvSlotPolicy::Private, ..] | [])) | None => false,
        },
        _ => true,
    }
}

crate::fingerprint::abi_constants! { VM_CONSTANTS;
    /// Maximum operations per expression program.
    pub const MAX_DAG_LEN: usize = 256;
    /// Maximum nested conditional branches.
    pub const MAX_BRANCH_DEPTH: usize = 16;
    /// Operand bit indicating explicit format precision.
    pub const FMT_PRECISION_FLAG: u16 = 0x0100;
    /// Maximum fractional digits for formatting.
    pub const FMT_MAX_PRECISION: u16 = 18;
    /// Expression section header size in bytes.
    pub const DAG_HEADER_LEN: usize = 16;
    /// Byte stride of program descriptors.
    pub const DAG_DESCRIPTOR_LEN: usize = 16;
    /// Encoded instruction width in bytes.
    pub const OP_BYTES: usize = 8;
    const REG_A: u8 = 1;
    const REG_B: u8 = 2;
    const REG_C: u8 = 4;
    const COARSE_TYPE_SHIFT: u8 = 3;
    const COARSE_TYPE_MASK: u8 = 0x0F;
    const NULLABLE_RESULT: u8 = 0x80;
    const FMT_PRECISION_MASK: u16 = 0x00FF;

    // Shared pure static & algebraic opcodes: 0x01..=0x13 (zero host bus, zero ambient state; shared by App & Mod)
    /// Opcode for a scalar constant.
    pub const OP_CONST_SCALAR: u8 = 0x01;
    /// Opcode for a color constant.
    pub const OP_CONST_COLOR: u8 = 0x02;
    /// Opcode for reading a token slot.
    pub const OP_LOAD_TOKEN: u8 = 0x03;
    /// Opcode for testing a pseudo-state mask.
    pub const OP_LOAD_PSEUDO_STATE: u8 = 0x04;

    /// Opcode for mode-selected arithmetic.
    pub const OP_PURE_ARITH: u8 = 0x05;
    /// Opcode for clamping a value.
    pub const OP_PURE_CLAMP: u8 = 0x06;
    /// Opcode for color operations.
    pub const OP_PURE_COLOR_OP: u8 = 0x07;
    /// Opcode for assembling a gradient.
    pub const OP_BUILD_GRADIENT: u8 = 0x08;
    /// Opcode for choosing between values.
    pub const OP_SELECT: u8 = 0x09;
    /// Opcode for branching on a false condition.
    pub const OP_BRANCH_FALSE: u8 = 0x0A;
    /// Opcode for equality and inequality tests.
    pub const OP_EQ_NE_CMP: u8 = 0x0B;
    /// Opcode for testing a nullable value.
    pub const OP_IS_NULL: u8 = 0x0C;
    /// Opcode for merging branch results.
    pub const OP_PHI_MERGE: u8 = 0x0D;
    /// Opcode for projecting a field or tuple element.
    pub const OP_FIELD_OR_TUPLE_GET: u8 = 0x0E;
    /// Opcode for extracting an optional value.
    pub const OP_UNWRAP_OPT: u8 = 0x0F;
    /// Opcode for constructing a composite value.
    pub const OP_MAKE_COMPOSITE: u8 = 0x10;
    /// Opcode for reading list length.
    pub const OP_LIST_LEN: u8 = 0x11;
    /// Opcode for testing an enum discriminant.
    pub const OP_IS_VARIANT: u8 = 0x12;
    /// Opcode for extracting a variant payload.
    pub const OP_VARIANT_PAYLOAD_GET: u8 = 0x13;

    // Parameter and live-state extension opcodes: 0x14..=0x23
    /// Opcode for reading a component parameter.
    pub const OP_LOAD_PARAM: u8 = 0x14;
    /// Opcode for reading host data.
    pub const OP_LOAD_EXTERN: u8 = 0x15;
    /// Opcode for reading retained state.
    pub const OP_LOAD_STATE: u8 = 0x16;
    /// Opcode for reading an inherited context.
    pub const OP_LOAD_CONTEXT: u8 = 0x17;
    /// Opcode for reading container data.
    pub const OP_LOAD_CONTAINER: u8 = 0x18;
    /// Opcode for subscripting a list.
    pub const OP_INDEX_LIST: u8 = 0x19;
    /// Opcode for reading a localized value.
    pub const OP_LOAD_I18N: u8 = 0x1A;
    /// Opcode for constructing a sizing value.
    pub const OP_CONSTRUCT_SIZE: u8 = 0x1B;
    /// Opcode for testing input presence.
    pub const OP_IS_PROVIDED: u8 = 0x1C;
    /// Opcode for constructing a rich span.
    pub const OP_RICH_SPAN: u8 = 0x1D;
    /// Opcode for assembling rich text.
    pub const OP_BUILD_RICH_TEXT: u8 = 0x1E;
    /// Opcode for formatting a value.
    pub const OP_FORMAT: u8 = 0x20;
    /// Opcode for reading scroll progress.
    pub const OP_LOAD_SCROLL_PROGRESS: u8 = 0x21;
    /// Opcode for testing scroll availability.
    pub const OP_LOAD_SCROLL_CAN_SCROLL: u8 = 0x22;
    /// Opcode for rendering a key chord.
    pub const OP_KEY_CHORD: u8 = 0x23;
    /// Opcode for looking up a keyed table entry.
    pub const OP_KEYED_LOOKUP: u8 = 0x24;
    /// Opcode for testing slot availability.
    pub const OP_HAS_SLOT: u8 = 0x25;
    /// Looks up a key in a bounded list using an immediate field index.
    pub const OP_BOUNDED_LOOKUP: u8 = 0x26;
    /// Register operand mask for a lookup.
    pub const LOOKUP_REG_MASK: u8 = 0b101;
    /// Immediate B selects a struct field ordinal or membership in a scalar list.
    pub const LOOKUP_CONTAINS: u16 = u16::MAX;

    /// Render the visible key chord caption.
    pub const KEY_CHORD_CAPTION: u16 = 0;
    /// Render an accessible key chord label.
    pub const KEY_CHORD_ARIA: u16 = 1;

    // Frozen v1 scalar modes. These are immediates in arg_c when c_is_reg is clear.
    /// Arithmetic mode for addition.
    pub const ARITH_ADD: u16 = 0;
    /// Arithmetic mode for subtraction.
    pub const ARITH_SUB: u16 = 1;
    /// Arithmetic mode for multiplication.
    pub const ARITH_MUL: u16 = 2;
    /// Arithmetic mode for division.
    pub const ARITH_DIV: u16 = 3;
    /// Arithmetic mode for remainder.
    pub const ARITH_REM: u16 = 4;
    /// Arithmetic mode for unary negation.
    pub const ARITH_NEG: u16 = 5;
    /// Arithmetic mode for logical inversion.
    pub const ARITH_NOT: u16 = 6;
    /// Arithmetic mode for strict less-than comparison.
    pub const ARITH_LT: u16 = 7;
    /// Arithmetic mode for inclusive upper-bound comparison.
    pub const ARITH_LE: u16 = 8;
    /// Arithmetic mode for strict greater-than comparison.
    pub const ARITH_GT: u16 = 9;
    /// Arithmetic mode for inclusive lower-bound comparison.
    pub const ARITH_GE: u16 = 10;
    // Modes 11 and 12 are reserved. Short-circuit logic uses structured branches.
    /// Arithmetic mode for ratio conversion.
    pub const ARITH_RATIO: u16 = 13;
    /// Arithmetic mode for selecting the minimum.
    pub const ARITH_MIN: u16 = 14;
    /// Arithmetic mode for selecting the maximum.
    pub const ARITH_MAX: u16 = 15;
    /// Arithmetic mode for absolute value.
    pub const ARITH_ABS: u16 = 16;
    /// Arithmetic mode for rounding to the nearest integer.
    pub const ARITH_ROUND: u16 = 17;
    /// Arithmetic mode for rounding down.
    pub const ARITH_FLOOR: u16 = 18;
    /// Arithmetic mode for rounding up.
    pub const ARITH_CEIL: u16 = 19;
    /// Arithmetic mode for sine.
    pub const ARITH_SIN: u16 = 20;
    /// Arithmetic mode for cosine.
    pub const ARITH_COS: u16 = 21;
    /// Arithmetic mode for two-argument arctangent.
    pub const ARITH_ATAN2: u16 = 22;
    /// Arithmetic mode for numeric conversion.
    pub const ARITH_NUMBER: u16 = 23;
    /// Arithmetic mode for percentage conversion.
    pub const ARITH_PCT: u16 = 24;
    /// Arithmetic mode for string concatenation.
    pub const ARITH_CONCAT: u16 = 25;
    /// Arithmetic mode for promoting a length to a size.
    pub const ARITH_LENGTH_TO_SIZE: u16 = 26;
    /// Arithmetic mode for promoting a length to a track.
    pub const ARITH_LENGTH_TO_TRACK: u16 = 27;
    /// Arithmetic mode for linear interpolation.
    pub const ARITH_LERP: u16 = 28;
    /// Arithmetic mode for inverse linear interpolation.
    pub const ARITH_INVERSE_LERP: u16 = 29;
    /// Arithmetic mode for mapping between intervals.
    pub const ARITH_REMAP: u16 = 30;

    /// Color mode for replacing alpha.
    pub const COLOR_WITH_ALPHA: u16 = 1;
    /// Color mode for linear RGBA components.
    pub const COLOR_LINEAR_RGBA: u16 = 2;
    /// Color mode for sRGB components with alpha.
    pub const COLOR_SRGBA: u16 = 3;
    // Compiler IR selectors for three-register color operations. On the wire,
    // arg_c holds the third register and the first input type selects the operation.
    /// Color mode for blending two inputs.
    pub const COLOR_MIX: u16 = 4;
    /// Color mode for OKLCH coordinates.
    pub const COLOR_OKLCH: u16 = 5;
    /// Gradient mode for a linear axis.
    pub const GRADIENT_LINEAR: u16 = 0;
    /// Gradient mode for radial distance.
    pub const GRADIENT_RADIAL: u16 = 1;
    /// Gradient mode for angular position.
    pub const GRADIENT_CONIC: u16 = 2;
    /// Sizing mode for fractional space.
    pub const SIZE_FR: u16 = 0;
    /// Sizing mode for flexible fitting.
    pub const SIZE_FLEX_FIT: u16 = 1;
    /// Sizing mode for paired track bounds.
    pub const SIZE_MINMAX: u16 = 2;
    /// Sizing mode for constrained content.
    pub const SIZE_FIT_CONTENT: u16 = 3;
    /// Track mode for fractional space.
    pub const SIZE_TRACK_FR: u16 = 4;
    /// Sizing mode for a length operand.
    pub const SIZE_FROM_LENGTH: u16 = 5;
    /// Track mode for explicit repetition.
    pub const SIZE_REPEAT: u16 = 6;
    /// Track mode for automatic filling.
    pub const SIZE_AUTO_FILL: u16 = 7;
    /// Track mode for automatic fitting.
    pub const SIZE_AUTO_FIT: u16 = 8;
    // Pure-opcode owners reuse the sizing modes as a separate arithmetic range.
    /// First arithmetic mode reserved for size construction.
    pub const ARITH_SIZE_MODE_BASE: u16 = 32;
    /// Last arithmetic mode reserved for size construction.
    pub const ARITH_SIZE_MODE_END: u16 = ARITH_SIZE_MODE_BASE + SIZE_AUTO_FIT;
    /// Arithmetic mode for square root.
    pub const ARITH_SQRT: u16 = 41;
    /// Arithmetic mode for Euclidean distance.
    pub const ARITH_HYPOT: u16 = 42;
    /// Tests a Number register for a finite value, preserving non-numeric faults.
    pub const ARITH_IS_FINITE: u16 = 43;
}

/// Queries over a verified bundle-local type table.
pub trait DagTypeTable {
    /// Returns the nominal shape for a local type ID.
    fn kind(&self, ty: u16) -> Option<NominalTypeKind>;
    /// Maps an exact type to its coarse VM category.
    fn coarse(&self, ty: u16) -> Option<u8>;
    /// Returns the number of addressable children of a type.
    fn slot_count(&self, ty: u16) -> Option<u16>;
    /// Resolves a child slot to its exact local type ID.
    fn child(&self, ty: u16, slot: u16) -> Option<u16>;
}

fn is_valid_type_id(types: &impl DagTypeTable, ty_id: u16) -> bool {
    if ty_id == TY_NULL_LITERAL {
        return true;
    }
    let base_ty = ty_id & !NULLABLE_TYPE_BIT;
    if base_ty < FIRST_NOMINAL_TYPE_ID {
        is_valid_builtin_base(base_ty)
    } else {
        types.kind(base_ty).is_some()
    }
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
            || !discrete_key(types, key)
        {
            return None;
        }
        return Some(types.child(table, 1)? | NULLABLE_TYPE_BIT);
    }
    match opcode {
        OP_BOUNDED_LOOKUP => {
            let [Some(list), None, Some(key)] = operands else {
                return None;
            };
            bounded_lookup_type(types, list, key, b)
        }
        OP_KEY_CHORD => key_chord_type(types, operands, c),
        OP_EQ_NE_CMP => Some(TY_BOOL_ID),
        OP_RICH_SPAN => Some(TY_RICH_SPAN_ID),
        OP_BUILD_RICH_TEXT => Some(TY_RICH_TEXT_ID),
        OP_FORMAT => Some(TY_STRING_ID),
        OP_PURE_ARITH | OP_PURE_CLAMP | OP_PURE_COLOR_OP | OP_BUILD_GRADIENT
        | OP_CONSTRUCT_SIZE => {
            if operands
                .into_iter()
                .flatten()
                .any(|ty| (ty & NULLABLE_TYPE_BIT) != 0)
            {
                return None;
            }
            match opcode {
                OP_PURE_ARITH if (ARITH_SIZE_MODE_BASE..=ARITH_SIZE_MODE_END).contains(&c) => {
                    if !matches!(operands, [_, _, None]) {
                        return None;
                    }
                    size_type(operands, b, c - ARITH_SIZE_MODE_BASE)
                }
                OP_PURE_ARITH => arithmetic_type(types, operands, b, c),
                OP_PURE_CLAMP => clamp_type(operands, c),
                OP_PURE_COLOR_OP => color_type(types, operands, b, c),
                OP_BUILD_GRADIENT => gradient_type(types, operands, b, c),
                OP_CONSTRUCT_SIZE => size_type(operands, b, c),
                _ => None,
            }
        }
        _ => None,
    }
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
        ([Some(TY_NUMBER_ID), None, None], ARITH_IS_FINITE) if b == 0 => Some(TY_BOOL_ID),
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

fn discrete_key(types: &impl DagTypeTable, key: u16) -> bool {
    matches!(key, TY_INT_ID | TY_U64_ID | TY_STRING_ID)
        || (key & NULLABLE_TYPE_BIT == 0
            && types.kind(key) == Some(NominalTypeKind::Enum)
            && types.slot_count(key).is_some_and(|count| {
                count != 0 && (0..count).all(|slot| types.child(key, slot).is_none())
            }))
}

fn bounded_lookup_type(types: &impl DagTypeTable, list: u16, key: u16, field: u16) -> Option<u16> {
    if list & NULLABLE_TYPE_BIT != 0
        || types.kind(list) != Some(NominalTypeKind::List)
        || !discrete_key(types, key)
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
            (types.kind(ty) == Some(NominalTypeKind::List)).then_some(TY_INT_ID)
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
        let reserved = r.u8_at(off + 8).ok_or(LoadError::InvalidExprDagTopology)?;
        let owner_raw = r.u8_at(off + 9).ok_or(LoadError::InvalidExprDagTopology)?;
        let is_mod_owner = owner_raw == (DagOwnerKind::ModOverride as u8)
            || owner_raw == (DagOwnerKind::ModSkin as u8);
        if owner_raw > (DagOwnerKind::ModSkin as u8) || (role == BundleRole::Mod) != is_mod_owner {
            return Err(LoadError::ModForbiddenBinarySection);
        }
        if op_off != cursor || op_len == 0 || op_len > MAX_DAG_LEN || reserved != 0 {
            return Err(LoadError::InvalidExprDagTopology);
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

/// Derives reader features from the instruction stream after checking all DAG boundaries.
pub fn flat_expr_dag_features(sec: &[u8], role: BundleRole) -> Result<u64, LoadError> {
    let (_, start) = verify_flat_expr_dag_directory(sec, role)?;
    let mut features = 0;
    for &[opcode, flags, ..] in sec
        .get(start..)
        .ok_or(LoadError::InvalidExprDagTopology)?
        .as_chunks::<OP_BYTES>()
        .0
    {
        match opcode {
            OP_BOUNDED_LOOKUP if flags & (REG_A | REG_B | REG_C) != LOOKUP_REG_MASK => {
                return Err(LoadError::InvalidExprDagTopology);
            }
            OP_BOUNDED_LOOKUP => features |= crate::ABI_FEAT_BOUNDED_LOOKUP_OP,
            OP_HAS_SLOT => features |= crate::ABI_FEAT_HAS_SLOT_OP,
            _ => {}
        }
    }
    Ok(features)
}

/// The role, owner policy, and exact result declared for an ABI v1 expression.
#[derive(Debug, Clone, Copy)]
pub struct DagVerification {
    pub(crate) role: BundleRole,
    pub(crate) owner_kind: DagOwnerKind,
    pub(crate) allow_mod_hdr_headroom: bool,
    pub(crate) expected_result_ty_id: u16,
}

impl DagVerification {
    /// Selects verification rules for an expression and its expected result.
    pub const fn new(
        role: BundleRole,
        owner_kind: DagOwnerKind,
        allow_mod_hdr_headroom: bool,
        expected_result_ty_id: u16,
    ) -> Self {
        Self {
            role,
            owner_kind,
            allow_mod_hdr_headroom,
            expected_result_ty_id,
        }
    }

    /// Container privilege class to enforce.
    pub const fn role(&self) -> BundleRole {
        self.role
    }

    /// Program context selecting legal data sources and instructions.
    pub const fn owner_kind(&self) -> DagOwnerKind {
        self.owner_kind
    }

    /// Whether Mod expressions may use HDR headroom.
    pub const fn allow_mod_hdr_headroom(&self) -> bool {
        self.allow_mod_hdr_headroom
    }

    /// Exact type required in the last live result register.
    pub const fn expected_result_ty_id(&self) -> u16 {
        self.expected_result_ty_id
    }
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
    } = config;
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
        let is_app_op = (OP_LOAD_PARAM..=OP_KEY_CHORD).contains(&opcode)
            || matches!(opcode, OP_HAS_SLOT | OP_BOUNDED_LOOKUP);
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
            if !is_valid_type_id(types, merged_ty)
                || types.coarse(merged_ty) != Some(out_coarse_ty)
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

        let fetch_live = |is_reg: bool, r_idx: u16| -> Result<Option<u16>, LoadError> {
            if !is_reg {
                return Ok(None);
            }
            let u = r_idx as usize;
            if u >= idx || !bit_is_set(&live_mask, u) {
                return Err(LoadError::InvalidExprDagTopology);
            }
            let ty = *reg_type_id
                .get(u)
                .ok_or(LoadError::InvalidExprDagTopology)?;
            if !is_valid_type_id(types, ty) {
                return Err(LoadError::InvalidExprDagTopology);
            }
            Ok(Some(ty))
        };
        let ty_a = fetch_live(a_is_reg, arg_a)?;
        let ty_b = fetch_live(b_is_reg, arg_b)?;
        let ty_c = fetch_live(c_is_reg, arg_c)?;

        if opcode == OP_BRANCH_FALSE {
            if !a_is_reg
                || b_is_reg
                || c_is_reg
                || out_coarse_ty != 0
                || out_nullable
                || ty_a != Some(TY_BOOL_ID)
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

        let computed_ty_id = match opcode {
            OP_CONST_SCALAR => {
                if a_is_reg || b_is_reg || c_is_reg || arg_b != 0 || arg_c != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                let res_ty =
                    source_ty_of(opcode, arg_a, 0).ok_or(LoadError::InvalidExprDagTopology)?;
                if !is_valid_type_id(types, res_ty) {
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
                // The accessibility preferences are public style inputs. HDR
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
                if ty_c != Some(TY_BOOL_ID) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                merge_branch_types(ta, tb).ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_IS_NULL => {
                let Some(ta) = ty_a else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if b_is_reg || c_is_reg || arg_b != 0 || arg_c != 0 || (ta & NULLABLE_TYPE_BIT) == 0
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
                if (ta & !NULLABLE_TYPE_BIT) != (tb & !NULLABLE_TYPE_BIT) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_BOOL_ID
            }
            OP_FIELD_OR_TUPLE_GET => {
                let obj_ty = ty_a
                    .filter(|&id| !b_is_reg && !c_is_reg && (id & NULLABLE_TYPE_BIT) == 0)
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if arg_c != 0
                    || !matches!(
                        types.kind(obj_ty),
                        Some(NominalTypeKind::Struct | NominalTypeKind::Tuple)
                    )
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                child_ty_of(opcode, obj_ty, arg_b, 0).ok_or(LoadError::InvalidExprDagTopology)?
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
                let base_ty = opt_ty & !NULLABLE_TYPE_BIT;
                if !is_valid_type_id(types, base_ty) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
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
                if (comp_ty & NULLABLE_TYPE_BIT) != 0 || comp_ty < FIRST_NOMINAL_TYPE_ID {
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
                            && (id & NULLABLE_TYPE_BIT) == 0
                            && id >= FIRST_NOMINAL_TYPE_ID
                    })
                    .ok_or(LoadError::InvalidExprDagTopology)?;
                if types.kind(list_ty) != Some(NominalTypeKind::List) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_INT_ID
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
                if types.kind(enum_ty) != Some(NominalTypeKind::Enum)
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
                if types.kind(enum_ty) != Some(NominalTypeKind::Enum) {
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
            OP_HAS_SLOT => {
                if a_is_reg
                    || b_is_reg
                    || c_is_reg
                    || arg_c != 0
                    || source_ty_of(opcode, arg_a, arg_b) != Some(TY_BOOL_ID)
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_BOOL_ID
            }
            OP_RICH_SPAN => {
                let Some(ta) = ty_a else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if (ta & NULLABLE_TYPE_BIT) != 0
                    || (ta != TY_STRING_ID && ta != TY_RICH_SPAN_ID)
                    || (!b_is_reg && arg_b != 0)
                    || (!c_is_reg && arg_c != 0)
                {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_RICH_SPAN_ID
            }
            OP_BUILD_RICH_TEXT => {
                if a_is_reg && !b_is_reg && !c_is_reg {
                    let Some(ta) = ty_a else {
                        return Err(LoadError::InvalidExprDagTopology);
                    };
                    if arg_b != 0
                        || arg_c != 0
                        || (ta & NULLABLE_TYPE_BIT) != 0
                        || types.kind(ta) != Some(NominalTypeKind::List)
                    {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    let elem_ty = child_ty_of(OP_INDEX_LIST, ta, 0, 0)
                        .ok_or(LoadError::InvalidExprDagTopology)?;
                    if elem_ty != TY_RICH_SPAN_ID {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                } else if b_is_reg {
                    if let Some(ta) = ty_a {
                        if ta != TY_RICH_TEXT_ID {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                    } else if arg_a != 0 {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    if ty_b != Some(TY_RICH_SPAN_ID) {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                    if let Some(tc) = ty_c {
                        if tc != TY_RICH_SPAN_ID {
                            return Err(LoadError::InvalidExprDagTopology);
                        }
                    } else if arg_c != 0 {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                } else {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                TY_RICH_TEXT_ID
            }
            OP_FORMAT => {
                let Some(tb) = ty_b else {
                    return Err(LoadError::InvalidExprDagTopology);
                };
                if c_is_reg || (tb & NULLABLE_TYPE_BIT) != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                if let Some(ta) = ty_a {
                    if ta != TY_STRING_ID {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                } else if arg_a != 0 {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                if !matches!(
                    tb,
                    TY_STRING_ID | TY_INT_ID | TY_U64_ID | TY_NUMBER_ID | TY_RATIO_ID | TY_BOOL_ID
                ) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                if arg_c != 0 {
                    let prec = arg_c & FMT_PRECISION_MASK;
                    if (arg_c & !(FMT_PRECISION_MASK | FMT_PRECISION_FLAG)) != 0
                        || (arg_c & FMT_PRECISION_FLAG) == 0
                        || prec > FMT_MAX_PRECISION
                        || !matches!(tb, TY_NUMBER_ID | TY_RATIO_ID)
                    {
                        return Err(LoadError::InvalidExprDagTopology);
                    }
                }
                TY_STRING_ID
            }
            OP_PURE_ARITH | OP_PURE_CLAMP | OP_PURE_COLOR_OP | OP_BUILD_GRADIENT
            | OP_CONSTRUCT_SIZE | OP_KEY_CHORD | OP_KEYED_LOOKUP | OP_BOUNDED_LOOKUP => {
                infer_operator_type(types, opcode, [ty_a, ty_b, ty_c], [arg_a, arg_b, arg_c])
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            OP_LOAD_I18N => {
                if a_is_reg || (!b_is_reg && arg_b != 0) || (!c_is_reg && arg_c != 0) {
                    return Err(LoadError::InvalidExprDagTopology);
                }
                i18n_ty_of(arg_a, [ty_a, ty_b, ty_c], arg_b, arg_c)
                    .filter(|&ty| matches!(ty, TY_STRING_ID | TY_RICH_TEXT_ID))
                    .ok_or(LoadError::InvalidExprDagTopology)?
            }
            _ => return Err(LoadError::InvalidExprDagTopology),
        };

        if !is_valid_type_id(types, computed_ty_id)
            || types.coarse(computed_ty_id) != Some(out_coarse_ty)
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
    if branch_sp != 0 || !bit_is_set(&live_mask, last_idx) || last_ty != expected_result_ty_id {
        return Err(LoadError::InvalidExprDagTopology);
    }
    Ok(reg_type_id)
}
