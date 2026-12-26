//! Frozen token identifiers, built-in queries, and constant folding.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{
    expr::{constant, length_bits, length_parts, load, scalar, text},
    types::Ty,
};
use crate::emit::dag::{Constant, Expr, ExprKind};
use fret_loader::{
    schema::{AuthoringSchema, QueryRoot},
    *,
};

pub(crate) const TEXT_STYLE_TAG: u8 = 12;
pub(crate) const IMPORTED_SCHEMA_ID: u16 = 2;

pub(crate) fn builtin_token(root: QueryRoot, key: &str) -> Option<Expr> {
    let field = AuthoringSchema::query_field(root, key.strip_prefix('.')?)?;
    Some(load(
        field.type_id,
        OP_LOAD_TOKEN,
        root.token_binding()?,
        field.slot,
    ))
}

pub(crate) fn preference_predicate(name: &str) -> Option<Expr> {
    match name {
        "high_contrast" => Some(Expr {
            ty: TY_BOOL_ID,
            // The zero mask denotes lexical contrast and adds no skin LUT axis.
            // Keep the host read explicit for preference invalidation and Mod policy.
            kind: ExprKind::Branch {
                condition: Box::new(builtin_token(QueryRoot::Env, ".prefers_high_contrast")?),
                yes: Box::new(constant(TY_BOOL_ID, 1)),
                no: Box::new(load(TY_BOOL_ID, OP_LOAD_PSEUDO_STATE, 0, 0)),
            },
        }),
        "reduced_motion" => builtin_token(QueryRoot::Env, ".prefers_reduced_motion"),
        _ => None,
    }
}

pub(crate) fn fold(mut value: Expr) -> Expr {
    match &mut value.kind {
        ExprKind::Composite { slots } => slots
            .iter_mut()
            .for_each(|(_, expr)| *expr = fold(expr.clone())),
        ExprKind::Branch { condition, yes, no } => {
            if let Some(condition) = scalar(&fold(*condition.clone())) {
                return fold(*if condition != 0 {
                    yes.clone()
                } else {
                    no.clone()
                });
            }
        }
        ExprKind::Coalesce { left, right } => {
            let left = fold(*left.clone());
            if left.ty == TY_NULL_LITERAL {
                return fold(*right.clone());
            }
            if scalar(&left).is_some() || text(&left).is_some() {
                return left;
            }
        }
        ExprKind::Binary {
            opcode,
            mode,
            left,
            right,
        } => {
            **left = fold(*left.clone());
            **right = fold(*right.clone());
            if let Some(bits) = fold_binary(value.ty, *opcode, *mode, left, right) {
                return constant(value.ty, bits);
            }
        }
        ExprKind::Apply { opcode, mode, args } => {
            args.iter_mut().for_each(|expr| *expr = fold(expr.clone()));
            if let Some(evaluated) = fold_apply(value.ty, *opcode, *mode, args) {
                return evaluated;
            }
        }
        _ => {}
    }
    value
}

pub(crate) fn fold_unary(mode: u16, value: &Expr) -> Option<u64> {
    use crate::emit::dag::*;

    let bits = scalar(value)?;
    Some(match (mode, value.ty) {
        (ARITH_NOT, TY_BOOL_ID) => u64::from(bits == 0),
        (ARITH_NEG, TY_INT_ID) => (bits as i64).checked_neg()? as u64,
        (ARITH_NEG, TY_LENGTH_ID) => {
            let (tag, bits) = length_parts(bits);
            length_bits(tag, -f32::from_bits(bits))
        }
        (ARITH_NEG, TY_NUMBER_ID | TY_ANGLE_ID | TY_DURATION_ID) => {
            (-f64::from_bits(bits)).to_bits()
        }
        (ARITH_NUMBER, TY_INT_ID) => (bits as i64 as f64).to_bits(),
        (ARITH_NUMBER, TY_RATIO_ID) => bits,
        (ARITH_LENGTH_TO_SIZE | ARITH_LENGTH_TO_TRACK, TY_LENGTH_ID) => bits,
        _ => return None,
    })
}

pub(crate) fn fold_apply(ty: Ty, opcode: u8, mode: u16, args: &[Expr]) -> Option<Expr> {
    use crate::emit::dag::*;

    let number = |expr: &Expr| {
        let bits = scalar(expr)?;
        match expr.ty {
            TY_INT_ID => Some(bits as i64 as f64),
            TY_NUMBER_ID | TY_RATIO_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID | TY_DURATION_ID => {
                Some(f64::from_bits(bits))
            }
            _ => None,
        }
    };
    let numeric = match (opcode, mode, args) {
        (OP_PURE_COLOR_OP, _, _) => return fold_color(mode, args, number),
        (OP_PURE_CLAMP, _, [lo, v, hi]) if ty == TY_INT_ID => {
            let result = (scalar(v)? as i64)
                .min(scalar(hi)? as i64)
                .max(scalar(lo)? as i64);
            return Some(constant(ty, result as u64));
        }
        (OP_PURE_CLAMP, _, [lo, v, hi]) => number(v)?.min(number(hi)?).max(number(lo)?),
        (OP_PURE_ARITH, ARITH_MIN | ARITH_MAX, [a, b]) if ty == TY_INT_ID => {
            let (a, b) = (scalar(a)? as i64, scalar(b)? as i64);
            return Some(constant(
                ty,
                if mode == ARITH_MIN {
                    a.min(b)
                } else {
                    a.max(b)
                } as u64,
            ));
        }
        (OP_PURE_ARITH, ARITH_MIN, [a, b]) => number(a)?.min(number(b)?),
        (OP_PURE_ARITH, ARITH_MAX, [a, b]) => number(a)?.max(number(b)?),
        (OP_PURE_ARITH, ARITH_ABS, [v]) if ty == TY_INT_ID => {
            return Some(constant(ty, (scalar(v)? as i64).checked_abs()? as u64));
        }
        (OP_PURE_ARITH, ARITH_ABS, [v]) => number(v)?.abs(),
        (OP_PURE_ARITH, ARITH_ROUND | ARITH_FLOOR | ARITH_CEIL, [v]) if ty == TY_INT_ID => {
            return Some(v.clone());
        }
        (OP_PURE_ARITH, ARITH_ROUND, [v]) => number(v)?.round(),
        (OP_PURE_ARITH, ARITH_FLOOR, [v]) => number(v)?.floor(),
        (OP_PURE_ARITH, ARITH_CEIL, [v]) => number(v)?.ceil(),
        (OP_PURE_ARITH, ARITH_RATIO, [v]) => number(v)?.clamp(0.0, 1.0),
        (OP_PURE_ARITH, ARITH_SIN, [v]) => number(v)?.sin(),
        (OP_PURE_ARITH, ARITH_COS, [v]) => number(v)?.cos(),
        (OP_PURE_ARITH, ARITH_ATAN2, [y, x]) => number(y)?.atan2(number(x)?),
        _ => return None,
    };
    numeric.is_finite().then(|| constant(ty, numeric.to_bits()))
}

fn fold_color(mode: u16, args: &[Expr], number: impl Fn(&Expr) -> Option<f64>) -> Option<Expr> {
    use crate::emit::dag::{
        COLOR_LINEAR_RGBA, COLOR_MIX, COLOR_OKLCH, COLOR_SRGBA, COLOR_WITH_ALPHA,
    };

    let rgba = |value: &Expr| match &value.kind {
        ExprKind::Constant(Constant::Color(bits)) => Some(bits.map(f32::from_bits)),
        _ => None,
    };
    let srgb = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lanes: [f32; 4] = match (mode, args) {
        (COLOR_LINEAR_RGBA | COLOR_SRGBA, [rgb, alpha]) => {
            let ExprKind::Composite { slots } = &rgb.kind else {
                return None;
            };
            let [(0, r), (1, g), (2, b)] = slots.as_slice() else {
                return None;
            };
            let alpha = number(alpha)?.clamp(0.0, 1.0) as f32;
            let convert = |x: f64| {
                let x = x as f32;
                if mode == COLOR_SRGBA {
                    srgb(x.clamp(0.0, 1.0))
                } else {
                    x.max(0.0)
                }
            };
            [
                convert(number(r)?) * alpha,
                convert(number(g)?) * alpha,
                convert(number(b)?) * alpha,
                alpha,
            ]
        }
        (COLOR_WITH_ALPHA, [color, alpha]) => {
            let [r, g, b, old_alpha] = rgba(color)?;
            let alpha = number(alpha)?.clamp(0.0, 1.0) as f32;
            if old_alpha > 0.0 {
                let unpremul = |c: f32| if old_alpha == 1.0 { c } else { c / old_alpha };
                [
                    unpremul(r) * alpha,
                    unpremul(g) * alpha,
                    unpremul(b) * alpha,
                    alpha,
                ]
            } else {
                [0.0, 0.0, 0.0, alpha]
            }
        }
        (COLOR_MIX, [a, b, t]) => {
            let t = number(t)?.clamp(0.0, 1.0);
            let [ar, ag, ab, aa] = rgba(a)?.map(f64::from);
            let [br, bg, bb, ba] = rgba(b)?.map(f64::from);
            let mix = |a, b| (a + (b - a) * t) as f32;
            [mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba)]
        }
        (COLOR_OKLCH, [lightness, chroma, hue]) => {
            let (l, c, h) = (number(lightness)?, number(chroma)?, number(hue)?);
            let (a, b) = (c * h.cos(), c * h.sin());
            let lms_l = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
            let lms_m = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
            let lms_s = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
            [
                (4.0767416621 * lms_l - 3.3077115913 * lms_m + 0.2309699292 * lms_s).max(0.0)
                    as f32,
                (-1.2684380046 * lms_l + 2.6097574011 * lms_m - 0.3413193965 * lms_s).max(0.0)
                    as f32,
                (-0.0041960863 * lms_l - 0.7034186147 * lms_m + 1.7076147010 * lms_s).max(0.0)
                    as f32,
                1.0,
            ]
        }
        _ => return None,
    };
    lanes.into_iter().all(f32::is_finite).then(|| Expr {
        ty: TY_COLOR_ID,
        kind: ExprKind::Constant(Constant::Color(lanes.map(f32::to_bits))),
    })
}

pub(crate) fn fold_binary(
    out: Ty,
    opcode: u8,
    mode: u16,
    left: &Expr,
    right: &Expr,
) -> Option<u64> {
    use crate::emit::dag::{
        ARITH_ADD, ARITH_DIV, ARITH_GE, ARITH_GT, ARITH_LE, ARITH_LT, ARITH_MUL, ARITH_REM,
        ARITH_SUB,
    };

    let (a, b) = (scalar(left)?, scalar(right)?);
    if opcode == OP_EQ_NE_CMP {
        return Some(u64::from((a == b) != (mode == 1)));
    }
    if opcode != OP_PURE_ARITH {
        return None;
    }
    if out == TY_INT_ID && left.ty == TY_INT_ID && right.ty == TY_INT_ID {
        return Some(match mode {
            ARITH_ADD => (a as i64).checked_add(b as i64)?,
            ARITH_SUB => (a as i64).checked_sub(b as i64)?,
            ARITH_MUL => (a as i64).checked_mul(b as i64)?,
            ARITH_REM => (a as i64).checked_rem(b as i64)?,
            _ => return None,
        } as u64);
    }
    if left.ty == TY_U64_ID && right.ty == TY_U64_ID {
        return Some(match mode {
            ARITH_ADD => a.checked_add(b)?,
            ARITH_SUB => a.checked_sub(b)?,
            ARITH_MUL => a.checked_mul(b)?,
            ARITH_DIV => a.checked_div(b)?,
            ARITH_REM => a.checked_rem(b)?,
            ARITH_LT => u64::from(a < b),
            ARITH_LE => u64::from(a <= b),
            ARITH_GT => u64::from(a > b),
            ARITH_GE => u64::from(a >= b),
            _ => return None,
        });
    }
    if out == TY_BOOL_ID && left.ty == TY_INT_ID && right.ty == TY_INT_ID {
        let (a, b) = (a as i64, b as i64);
        return Some(u64::from(match mode {
            ARITH_LT => a < b,
            ARITH_LE => a <= b,
            ARITH_GT => a > b,
            ARITH_GE => a >= b,
            _ => return None,
        }));
    }
    let (ax, bx) = if matches!(left.ty, TY_LENGTH_ID) && matches!(right.ty, TY_LENGTH_ID) {
        let (atag, ax) = length_parts(a);
        let (btag, bx) = length_parts(b);
        if atag != btag {
            return None;
        }
        let (x, y) = (f32::from_bits(ax), f32::from_bits(bx));
        if out == TY_LENGTH_ID && matches!(mode, ARITH_ADD | ARITH_SUB) {
            let value = if mode == ARITH_ADD { x + y } else { x - y };
            return value.is_finite().then(|| length_bits(atag, value));
        }
        (f64::from(x), f64::from(y))
    } else if out == TY_LENGTH_ID {
        let (len, number, tag) = if left.ty == TY_LENGTH_ID {
            (a, b, right.ty)
        } else {
            (b, a, left.ty)
        };
        let (unit, size) = length_parts(len);
        let num = if tag == TY_INT_ID {
            number as i64 as f64
        } else {
            f64::from_bits(number)
        };
        let size = f32::from_bits(size);
        let v = match mode {
            ARITH_MUL => size * num as f32,
            ARITH_DIV if left.ty == TY_LENGTH_ID => size / num as f32,
            _ => return None,
        };
        return v.is_finite().then(|| length_bits(unit, v));
    } else {
        (
            if left.ty == TY_INT_ID {
                a as i64 as f64
            } else {
                f64::from_bits(a)
            },
            if right.ty == TY_INT_ID {
                b as i64 as f64
            } else {
                f64::from_bits(b)
            },
        )
    };
    if out == TY_BOOL_ID {
        return Some(u64::from(match mode {
            ARITH_LT => ax < bx,
            ARITH_LE => ax <= bx,
            ARITH_GT => ax > bx,
            ARITH_GE => ax >= bx,
            _ => return None,
        }));
    }
    let val = match mode {
        ARITH_ADD => ax + bx,
        ARITH_SUB => ax - bx,
        ARITH_MUL => ax * bx,
        ARITH_DIV => ax / bx,
        ARITH_REM => ax % bx,
        _ => return None,
    };
    val.is_finite().then(|| val.to_bits())
}

/// Maps the caller's named lexical variants to frozen v1 IDs, regardless of
/// their enum order. Non-token variants use the reserved sentinel.
macro_rules! frozen_token_tag {
    ($kind:expr, $lexical:ident) => {
        match $kind {
            $lexical::Bom => 0,
            $lexical::Whitespace => 1,
            $lexical::Newline => 2,
            $lexical::BareCr => 3,
            $lexical::LineComment => 4,
            $lexical::DocComment => 5,
            $lexical::BlockComment => 6,
            $lexical::Ident => 7,
            $lexical::NumCandidate => 8,
            $lexical::Color => 9,
            $lexical::String => 10,
            $lexical::Raw => 11,
            $lexical::FmtOpen => 12,
            $lexical::FmtText => 13,
            $lexical::FmtEscape => 14,
            $lexical::InterpOpen => 15,
            $lexical::FmtColon => 16,
            $lexical::FmtPrecision => 17,
            $lexical::InterpClose => 18,
            $lexical::FmtClose => 19,
            $lexical::LParen => 20,
            $lexical::RParen => 21,
            $lexical::LBracket => 22,
            $lexical::RBracket => 23,
            $lexical::LBrace => 24,
            $lexical::RBrace => 25,
            $lexical::Comma => 26,
            $lexical::Semicolon => 27,
            $lexical::Dot => 28,
            $lexical::DotDot => 29,
            $lexical::ColonColon => 30,
            $lexical::At => 31,
            $lexical::Amp => 32,
            $lexical::Dollar => 33,
            $lexical::Ellipsis => 34,
            $lexical::BindForward => 35,
            $lexical::Bind => 36,
            $lexical::Arrow => 37,
            $lexical::ThinArrow => 38,
            $lexical::Colon => 39,
            $lexical::ColonEq => 40,
            $lexical::Eq => 41,
            $lexical::Question => 42,
            $lexical::QuestionDot => 43,
            $lexical::Coalesce => 44,
            $lexical::Or => 45,
            $lexical::Pipe => 46,
            $lexical::And => 47,
            $lexical::Bang => 48,
            $lexical::EqEq => 49,
            $lexical::NotEq => 50,
            $lexical::Lt => 51,
            $lexical::Le => 52,
            $lexical::Gt => 53,
            $lexical::Ge => 54,
            $lexical::GtGt => 55,
            $lexical::GtGtEq => 56,
            $lexical::Plus => 57,
            $lexical::Minus => 58,
            $lexical::Star => 59,
            $lexical::Slash => 60,
            $lexical::Percent => 61,
            $lexical::Missing => 62,
            $lexical::ErrorToken => 63,
            $lexical::Eof => 64,
            _ => u16::MAX,
        }
    };
}
pub(crate) use frozen_token_tag;
