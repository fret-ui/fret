//! Lower canonical masks once per image. Compact ROM uses the original ABI
//! ordinals. Wide ROM uses the same bit positions as the retained tree.
use super::*;
use crate::model::expr::FREEZE_A_STATES;
use sema::lut::{StateTable, pseudo as bit};
const RTL: u32 = 1 << 24;
pub(super) fn mask(name: &str) -> Option<u32> {
    bit::<u32>(name).or((name == "rtl").then_some(RTL))
}
pub(super) fn pseudo(mask: u32) -> Expr {
    Expr::new(
        TY_BOOL_ID,
        E::Load {
            opcode: OP_LOAD_PSEUDO_STATE,
            a: mask as u16,
            b: (mask >> 16) as u16,
        },
    )
}
fn compact(mask: u32) -> Option<u16> {
    if mask == 0 {
        return Some(0);
    }
    FREEZE_A_STATES
        .iter()
        .position(|n| self::mask(n) == Some(mask))
        .map(|i| 1 << i)
}
impl Image {
    pub(super) fn select_pseudo_encoding(&mut self) -> Result<()> {
        // The ROM has a packed ordinal for dragging. Keep it when all
        // selectors have legacy ordinals. New axes use the canonical order.
        self.wide = self.dags.iter().any(|d| {
            d.root.preorder().any(|e| {
                if matches!(e.kind, E::ScopedPseudo { .. }) {
                    return true;
                }
                if let E::Load {
                    opcode: OP_LOAD_PSEUDO_STATE,
                    a,
                    b,
                } = e.kind
                {
                    let mask = u32::from(a) | u32::from(b) << 16;
                    return mask != RTL
                        && (compact(mask).is_none()
                            || (d.owner == DagOwnerKind::ModOverride && b != 0));
                }
                false
            })
        });
        let canonical = self.wide;
        let rtl = crate::model::tokens::builtin_token(schema::QueryRoot::View, ".is_rtl")
            .ok_or(INVALID)?;
        for dag in &mut self.dags {
            dag.root.visit_mut(&mut |expr| {
                if let E::Load {
                    opcode: OP_LOAD_PSEUDO_STATE,
                    a,
                    b,
                } = expr.kind
                {
                    let mask = u32::from(a) | (u32::from(b) << 16);
                    if !canonical && let Some(packed) = compact(mask) {
                        if (a, b) != (packed, 0) {
                            expr.kind = E::Load {
                                opcode: OP_LOAD_PSEUDO_STATE,
                                a: packed,
                                b: 0,
                            };
                        }
                    } else if mask == RTL {
                        *expr = rtl.clone();
                    }
                }
            });
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Dense {
    pub mask: u32,
    pub rows: Vec<Vec<(usize, bool)>>,
    pub entries: Vec<u16>,
}
// Semantic buckets can prune different axes per variant. The ROM reader indexes
// one rectangular array. Leave guards residual if that rectangle exceeds 512.
pub(super) fn dense(t: &StateTable, wide: bool) -> Result<Dense> {
    let mut out = Dense::default();
    let mut axes = Vec::new();
    if wide {
        out.mask = t.pseudo_mask;
        for i in 0..24 {
            if out.mask & (1 << i) != 0 {
                axes.push(1 << i)
            }
        }
    } else {
        for name in FREEZE_A_STATES {
            let m = mask(name).ok_or(INVALID)?;
            if t.authored_mask & m != 0 {
                out.mask |= u32::from(compact(m).ok_or(INVALID)?);
                axes.push(m);
            }
        }
    }
    if (t.buckets.len() << axes.len()) > 512 || wide && t.authored_mask & RTL != 0 {
        out.mask = 0;
        out.rows
            .push((0..t.guards.len()).map(|i| (i, true)).collect());
        out.entries.resize(t.buckets.len(), 0);
        return Ok(out);
    }
    for v in 0..t.buckets.len() {
        for bucket in 0..1usize << axes.len() {
            let bits = axes
                .iter()
                .enumerate()
                .filter(|(i, _)| bucket & (1 << i) != 0)
                .fold(0, |a, (_, bit)| a | bit);
            let mut row = t.row_for(v, bits).ok_or(INVALID)?.to_vec();
            if !wide {
                row.sort_unstable();
            }
            let idx = out.rows.iter().position(|r| *r == row).unwrap_or_else(|| {
                out.rows.push(row);
                out.rows.len() - 1
            });
            out.entries.push(short(idx)?);
        }
    }
    Ok(out)
}

pub(super) fn literal(on: bool) -> Expr {
    Expr::new(TY_BOOL_ID, E::Constant(Constant::Bits(on.into())))
}
pub(super) fn not(value: Expr) -> Expr {
    Expr::new(
        TY_BOOL_ID,
        E::Unary {
            opcode: OP_PURE_ARITH,
            mode: dag::ARITH_NOT,
            value,
        },
    )
}
pub(super) fn and(a: Expr, b: Expr) -> Expr {
    expression::branch(a, b, literal(false))
}

#[derive(Default)]
pub(super) struct StyleScope {
    pub cascade: sema::lut::Cascade,
    pub count: u16,
    pub watches: Vec<(String, u32)>,
}
impl StyleScope {
    pub fn watch(&mut self, name: String, mask: u32) -> Result<Expr> {
        let index = if let Some(i) = self.watches.iter().position(|(n, _)| n == &name) {
            self.watches.get_mut(i).ok_or(INVALID)?.1 |= mask;
            i
        } else {
            self.watches.push((name, mask));
            self.watches.len() - 1
        };
        let watch = self.count.checked_add(short(index + 1)?).ok_or(CAP)?;
        Ok(Expr::new(TY_BOOL_ID, E::ScopedPseudo { mask, watch }))
    }
}
pub(super) fn axes(value: &Expr) -> u32 {
    let mut mask = 0;
    for e in value.preorder() {
        mask |= match e.kind {
            E::ScopedPseudo { mask, .. } => mask,
            E::Load {
                opcode: OP_LOAD_PSEUDO_STATE,
                a,
                b,
            } => u32::from(a) | (u32::from(b) << 16),
            E::Load {
                opcode: OP_LOAD_TOKEN,
                a: 1,
                b,
            } if ["prefers_high_contrast", "prefers_reduced_motion"]
                .iter()
                .any(|name| {
                    schema::AuthoringSchema::query_field(schema::QueryRoot::Env, name)
                        .is_some_and(|f| f.slot() == b)
                }) =>
            {
                sema::lut::PREFERENCE
            }
            _ => 0,
        };
    }
    mask
}
