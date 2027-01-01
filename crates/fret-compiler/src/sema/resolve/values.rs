//! Constant literals, pattern matching, enum construction and binary operators.

use super::*;
use crate::sema::{
    parse_color_literal, split_numeric,
    types::{LENGTH_UNIT_PERCENT, SIZE_UNIT_FR},
};
use fret_loader::{
    LEN_TAG_DP, LEN_TAG_PX, LEN_TAG_REM, LEN_TAG_VH, LEN_TAG_VMAX, LEN_TAG_VMIN, LEN_TAG_VW,
};

impl<'a> HirResolver<'a> {
    pub(super) fn eval_literal(
        &self,
        body: &BodyHir,
        lit: Literal,
        negative: bool,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        let want_prim = want.and_then(|t| self.types.as_primitive(self.types.strip_option(t)));
        Some(match lit {
            Literal::Bool(_)
            | Literal::Null
            | Literal::Str(_)
            | Literal::RawStr(_)
            | Literal::U64(_) => pattern_literal(body, lit, false)?,
            Literal::Color(s) => ConstValue::Color(parse_color_literal(body.text(s)?)?),
            Literal::Int(s) => {
                let ConstValue::Int(v) = pattern_literal(body, Literal::Int(s), negative)? else {
                    return None;
                };
                if want_prim == Some(PrimitiveType::Ratio) && (negative || !matches!(v, 0 | 1)) {
                    return None;
                }
                if v == 0
                    && matches!(
                        want_prim,
                        Some(
                            PrimitiveType::Length
                                | PrimitiveType::NonPercentLength
                                | PrimitiveType::Size
                                | PrimitiveType::TrackSize
                        )
                    )
                {
                    ConstValue::Length {
                        unit_tag: LEN_TAG_PX,
                        value_bits: 0.0f32.to_bits(),
                    }
                } else if matches!(
                    want_prim,
                    Some(
                        PrimitiveType::Number
                            | PrimitiveType::Ratio
                            | PrimitiveType::Duration
                            | PrimitiveType::Angle
                    )
                ) {
                    ConstValue::float(v as f64)
                } else if want_prim == Some(PrimitiveType::U64) && v >= 0 {
                    ConstValue::U64(v as u64)
                } else {
                    ConstValue::Int(v)
                }
            }
            Literal::Float(s) => {
                let v: f64 = body.text(s)?.replace('_', "").parse().ok()?;
                ConstValue::float(v)
            }
            Literal::Length(s) => {
                let (num, suffix) = split_numeric(body.text(s)?)?;
                let v: f64 = num.replace('_', "").parse().ok()?;
                match suffix {
                    "dp" => ConstValue::Length {
                        unit_tag: LEN_TAG_DP,
                        value_bits: (v as f32).to_bits(),
                    },
                    "px" => ConstValue::Length {
                        unit_tag: LEN_TAG_PX,
                        value_bits: (v as f32).to_bits(),
                    },
                    "rem" => ConstValue::Length {
                        unit_tag: LEN_TAG_REM,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vw" => ConstValue::Length {
                        unit_tag: LEN_TAG_VW,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vh" => ConstValue::Length {
                        unit_tag: LEN_TAG_VH,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vmin" => ConstValue::Length {
                        unit_tag: LEN_TAG_VMIN,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vmax" => ConstValue::Length {
                        unit_tag: LEN_TAG_VMAX,
                        value_bits: (v as f32).to_bits(),
                    },
                    "%" if want_prim == Some(PrimitiveType::Ratio) => ConstValue::float(v / 100.0),
                    "%" => ConstValue::Length {
                        unit_tag: LENGTH_UNIT_PERCENT,
                        value_bits: (v as f32).to_bits(),
                    },
                    "fr" => ConstValue::Length {
                        unit_tag: SIZE_UNIT_FR,
                        value_bits: (v as f32).to_bits(),
                    },
                    "ms" => ConstValue::float(v),
                    "s" => ConstValue::float(v * 1000.0),
                    "rad" => ConstValue::float(v),
                    "deg" => ConstValue::float(v.to_radians()),
                    "turn" => ConstValue::float(v * std::f64::consts::TAU),
                    "x" => ConstValue::float(v),
                    _ => return None,
                }
            }
        })
    }
}

pub(crate) fn pattern_literal(body: &BodyHir, lit: Literal, negative: bool) -> Option<ConstValue> {
    Some(match (lit, negative) {
        (Literal::Bool(b), false) => ConstValue::Bool(b),
        (Literal::Null, false) => ConstValue::Null,
        (Literal::Int(k), negative) => {
            let raw = body.text(k)?.replace('_', "");
            let n = if negative {
                format!("-{raw}").parse().ok()?
            } else {
                raw.parse().ok()?
            };
            ConstValue::Int(n)
        }
        (Literal::U64(k), false) => {
            let (digits, _) = split_numeric(body.text(k)?)?;
            ConstValue::U64(digits.replace('_', "").parse().ok()?)
        }
        (Literal::Str(k) | Literal::RawStr(k), false) => {
            ConstValue::String(decode_literal_string(body.text(k)?)?)
        }
        _ => return None,
    })
}

pub(in crate::sema) fn match_const_pattern(
    b: &BodyHir,
    pat: Handle<HirPattern>,
    value: &ConstValue,
    expected: Option<(&TypeArena, TypeId)>,
    bindings: &mut BTreeMap<String, ConstValue>,
) -> Option<bool> {
    use ConstValue as V;
    crate::hir::worklist::run(
        bindings,
        (pat, value, expected),
        async |mut frame, (pat, value, expected)| match *b.patterns().get(pat)? {
            HirPattern::Tuple(block) => {
                let V::Tuple(values) = value else {
                    return Some(false);
                };
                let Some(pairs) = crate::sema::tuple_patterns(b, block, values.len()) else {
                    return Some(false);
                };
                for (p_index, p) in pairs {
                    if !frame.child((p, values.get(p_index)?, None)).await? {
                        return Some(false);
                    }
                }
                Some(true)
            }
            HirPattern::Alternative(block) => {
                for &st in b.block(block).unwrap_or_default() {
                    if let HirStmt::Pattern(case) = st {
                        let saved = frame.clone();
                        if frame.child((case, value, expected)).await? {
                            return Some(true);
                        }
                        *frame = saved;
                    }
                }
                Some(false)
            }
            HirPattern::Rest => Some(true),
            HirPattern::Bind(k) => {
                let name = b.text(k)?;
                if name != "_" {
                    frame.insert(name.to_owned(), value.clone());
                }
                Some(true)
            }
            HirPattern::Literal(lit, negative) => {
                Some(*value == pattern_literal(b, lit, negative)?)
            }
            HirPattern::Variant(e, args, _) => {
                let V::Enum {
                    name: val_name,
                    payload,
                    ..
                } = value
                else {
                    return Some(false);
                };
                let pat_name = crate::sema::dot_member_name(b, e)
                    .map(str::to_owned)
                    .or_else(|| crate::sema::body_path_string(b, e))?;
                let variant_name = pat_name.rsplit("::").next()?;
                if let Some((types, enum_ty)) = expected
                    && types.variant(enum_ty, variant_name).is_none()
                {
                    return Some(false);
                }
                if val_name != variant_name {
                    return Some(false);
                }
                let mut positional = payload.as_deref();
                for stmt in b.block(args)? {
                    let HirStmt::Pattern(p) = *stmt else { continue };
                    let (p, field) = match *b.patterns().get(p)? {
                        HirPattern::Rest => continue,
                        HirPattern::Named(k, p) => {
                            let V::Record(fields) = payload.as_deref()? else {
                                return None;
                            };
                            (p, fields.get(b.text(k)?)?)
                        }
                        _ => (p, positional.take()?),
                    };
                    if !frame.child((p, field, None)).await? {
                        return Some(false);
                    }
                }
                Some(true)
            }
            _ => None,
        },
    )
}

pub(super) fn enum_payload(
    body: &BodyHir,
    member: &str,
    variant: u16,
    args: &[HirArg],
    mut values: Vec<ConstValue>,
) -> Option<ConstValue> {
    let payload = match args {
        [] => return None,
        [HirArg::Value(_)] => values.pop()?,
        _ => {
            let mut fields = BTreeMap::new();
            for (arg, value) in args.iter().zip(values) {
                let HirArg::Named(k, _) = *arg else {
                    return None;
                };
                fields.insert(body.text(k)?.to_owned(), value);
            }
            ConstValue::Record(fields)
        }
    };
    Some(ConstValue::Enum {
        variant,
        name: member.to_owned(),
        payload: Some(Box::new(payload)),
    })
}

fn finite_length(unit_tag: u32, value: f32) -> Option<ConstValue> {
    value.is_finite().then(|| ConstValue::Length {
        unit_tag,
        value_bits: value.to_bits(),
    })
}

pub(super) fn eval_binary_const(
    op: crate::hir::BinaryOp,
    lhs: ConstValue,
    rhs: ConstValue,
) -> Option<ConstValue> {
    use crate::hir::BinaryOp as Op;
    match op {
        Op::Coalesce => Some(if lhs == ConstValue::Null { rhs } else { lhs }),
        Op::Equal | Op::NotEqual => {
            let equal = match (&lhs, &rhs) {
                (
                    ConstValue::Length {
                        unit_tag: a,
                        value_bits: x,
                    },
                    ConstValue::Length {
                        unit_tag: b,
                        value_bits: y,
                    },
                ) => {
                    let (x, y) = (f32::from_bits(*x), f32::from_bits(*y));
                    if a != b
                        || matches!(*a, LEN_TAG_VW..=LEN_TAG_VMAX)
                        || !x.is_finite()
                        || !y.is_finite()
                    {
                        return None;
                    }
                    x == y
                }
                (
                    ConstValue::Enum {
                        name: x,
                        payload: a,
                        ..
                    },
                    ConstValue::Enum {
                        name: y,
                        payload: b,
                        ..
                    },
                ) => x == y && a == b,
                _ => lhs == rhs,
            };
            Some(ConstValue::Bool(equal == (op == Op::Equal)))
        }
        Op::And => match (lhs, rhs) {
            (ConstValue::Bool(a), ConstValue::Bool(b)) => Some(ConstValue::Bool(a && b)),
            _ => None,
        },
        Op::Or => match (lhs, rhs) {
            (ConstValue::Bool(a), ConstValue::Bool(b)) => Some(ConstValue::Bool(a || b)),
            _ => None,
        },
        Op::Add | Op::Subtract | Op::Multiply | Op::Divide | Op::Remainder => match (lhs, rhs) {
            (ConstValue::Int(a), ConstValue::Int(b)) => match op {
                Op::Add => Some(ConstValue::Int(a.checked_add(b)?)),
                Op::Subtract => Some(ConstValue::Int(a.checked_sub(b)?)),
                Op::Multiply => Some(ConstValue::Int(a.checked_mul(b)?)),
                Op::Divide if b != 0 => Some(ConstValue::float(a as f64 / b as f64)),
                Op::Remainder if b != 0 => Some(ConstValue::Int(a.checked_rem(b)?)),
                _ => None,
            },
            (ConstValue::U64(a), ConstValue::U64(b)) => match op {
                Op::Add => Some(ConstValue::U64(a.checked_add(b)?)),
                Op::Subtract => Some(ConstValue::U64(a.checked_sub(b)?)),
                Op::Multiply => Some(ConstValue::U64(a.checked_mul(b)?)),
                Op::Divide if b != 0 => Some(ConstValue::U64(a / b)),
                Op::Remainder if b != 0 => Some(ConstValue::U64(a % b)),
                _ => None,
            },
            (
                ConstValue::Length {
                    unit_tag: t1,
                    value_bits: b1,
                },
                ConstValue::Length {
                    unit_tag: t2,
                    value_bits: b2,
                },
            ) if t1 == t2 => {
                let a = f32::from_bits(b1);
                let b = f32::from_bits(b2);
                if !a.is_finite() || !b.is_finite() {
                    return None;
                }
                match op {
                    Op::Add => finite_length(t1, a + b),
                    Op::Subtract => finite_length(t1, a - b),
                    Op::Divide if b != 0.0 && !matches!(t1, LEN_TAG_VW..=LEN_TAG_VMAX) => {
                        Some(ConstValue::float(f64::from(a) / f64::from(b)))
                    }
                    _ => None,
                }
            }
            (
                ConstValue::Length {
                    unit_tag,
                    value_bits,
                },
                scalar,
            ) => {
                let s = scalar.as_f64()? as f32;
                let a = f32::from_bits(value_bits);
                if !s.is_finite() {
                    return None;
                }
                match op {
                    Op::Multiply => finite_length(unit_tag, a * s),
                    Op::Divide if s != 0.0 => finite_length(unit_tag, a / s),
                    _ => None,
                }
            }
            (
                scalar,
                ConstValue::Length {
                    unit_tag,
                    value_bits,
                },
            ) if op == Op::Multiply => {
                let s = scalar.as_f64()? as f32;
                let a = f32::from_bits(value_bits);
                finite_length(unit_tag, s * a)
            }
            (a, b) => {
                let x = a.as_f64()?;
                let y = b.as_f64()?;
                let res = match op {
                    Op::Add => x + y,
                    Op::Subtract => x - y,
                    Op::Multiply => x * y,
                    Op::Divide if y != 0.0 => x / y,
                    Op::Remainder if y != 0.0 => x % y,
                    _ => return None,
                };
                res.is_finite().then(|| ConstValue::float(res))
            }
        },
        Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual => {
            if let (ConstValue::Int(a), ConstValue::Int(b)) = (&lhs, &rhs) {
                return Some(ConstValue::Bool(match op {
                    Op::Less => a < b,
                    Op::LessEqual => a <= b,
                    Op::Greater => a > b,
                    Op::GreaterEqual => a >= b,
                    _ => unreachable!(),
                }));
            }
            if let (ConstValue::U64(a), ConstValue::U64(b)) = (&lhs, &rhs) {
                return Some(ConstValue::Bool(match op {
                    Op::Less => a < b,
                    Op::LessEqual => a <= b,
                    Op::Greater => a > b,
                    Op::GreaterEqual => a >= b,
                    _ => unreachable!(),
                }));
            }
            let x = lhs.as_f64()?;
            let y = rhs.as_f64()?;
            Some(ConstValue::Bool(match op {
                Op::Less => x < y,
                Op::LessEqual => x <= y,
                Op::Greater => x > y,
                Op::GreaterEqual => x >= y,
                _ => unreachable!(),
            }))
        }
    }
}

#[test]
fn constant_lengths_require_finite_values_and_stable_units() {
    use crate::hir::BinaryOp as Op;
    let length = |unit_tag, v: f32| ConstValue::Length {
        unit_tag,
        value_bits: v.to_bits(),
    };
    for unit in LEN_TAG_VW..=LEN_TAG_VMAX {
        for op in [Op::Equal, Op::NotEqual, Op::Divide] {
            assert_eq!(
                eval_binary_const(op, length(unit, 1.), length(unit, 2.)),
                None
            );
        }
    }
    let max = length(LEN_TAG_DP, f32::MAX);
    assert_eq!(eval_binary_const(Op::Add, max.clone(), max.clone()), None);
    assert_eq!(
        eval_binary_const(Op::Multiply, max.clone(), ConstValue::Int(2)),
        None
    );
    assert_eq!(
        eval_binary_const(Op::Multiply, ConstValue::Int(2), max.clone()),
        None
    );
    assert_eq!(
        eval_binary_const(Op::Divide, max, ConstValue::float(0.5)),
        None
    );
}
