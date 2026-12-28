//! ABI expression values and built-in property type hints.

use super::types::{Ty, nullable};
use crate::emit::dag::{Constant, Expr, ExprKind};
use fret_loader::*;

pub(crate) fn constant(ty: Ty, bits: u64) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Constant(Constant::Bits(bits)),
    }
}

pub(crate) fn string_expr(value: String) -> Expr {
    Expr {
        ty: TY_STRING_ID,
        kind: ExprKind::Constant(Constant::String(value)),
    }
}

pub(crate) fn load(ty: Ty, opcode: u8, a: u16, b: u16) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Load { opcode, a, b },
    }
}

pub(crate) fn unary(ty: Ty, opcode: u8, mode: u16, value: Expr) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Unary {
            opcode,
            mode,
            value: Box::new(value),
        },
    }
}

pub(crate) fn branch(ty: Ty, condition: Expr, yes: Expr, no: Expr) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Branch {
            condition: Box::new(condition),
            yes: Box::new(yes),
            no: Box::new(no),
        },
    }
}

pub(crate) const LENGTH_PERCENT: u32 = 6;

pub(crate) fn length_bits(tag: u32, value: f32) -> u64 {
    (u64::from(tag) << 32) | u64::from(value.to_bits())
}

pub(crate) fn length_parts(bits: u64) -> (u32, u32) {
    ((bits >> 32) as u32, bits as u32)
}

pub(crate) fn scalar(expr: &Expr) -> Option<u64> {
    match &expr.kind {
        ExprKind::Constant(Constant::Bits(bits)) => Some(*bits),
        ExprKind::Constant(Constant::Asset { id, .. }) => Some(u64::from(*id)),
        _ => None,
    }
}

pub(crate) fn text(expr: &Expr) -> Option<&str> {
    if let ExprKind::Constant(Constant::String(value)) = &expr.kind {
        Some(value)
    } else {
        None
    }
}

pub(crate) const FREEZE_A_STATES: [&str; 15] = [
    "hover",
    "pressed",
    "focused",
    "focus_visible",
    "disabled",
    "readonly",
    "rtl",
    "selected",
    "checked",
    "indeterminate",
    "open",
    "active",
    "dragging",
    "drop_target",
    "invalid",
];
// Indexed by fret_loader::PseudoStateMask. RTL is inherited, not a mask bit.
pub(crate) const PSEUDO_STATES: [&str; 24] = [
    "hover",
    "pressed",
    "focused",
    "focus_visible",
    "disabled",
    "drop_target",
    "checked",
    "selected",
    "focus_within",
    "invalid",
    "readonly",
    "indeterminate",
    "open",
    "exiting",
    "active",
    "focus_visible_within",
    "starting",
    "ending",
    "empty",
    "placeholder_shown",
    "dragging",
    "resizing",
    "first_item",
    "last_item",
];

pub(crate) fn property_type(n: &str) -> Option<Ty> {
    if let Some(prop) = schema::BuiltinProp::from_name(n) {
        return prop.abi_type();
    }
    // Record members, shorthand expansions, directives and editor inputs.
    Some(match n {
        "width" | "height" | "offset" | "spread" | "extent" | "blur" | "radius_start"
        | "radius_end" | "radius_top" | "radius_bottom" => TY_LENGTH_ID,
        "iterations_count" | "max_length" => TY_INT_ID,
        "caret_blink_ms" => nullable(TY_INT_ID),
        "ratio" => TY_RATIO_ID,
        "duration" | "delay" => TY_DURATION_ID,
        "remember"
        | "select_all_on_focus"
        | "deselect_on_focus_loss"
        | "middle_mouse_paste"
        | "primary_enter_submit"
        | "clear_on_escape" => TY_BOOL_ID,
        "ime_purpose" | "input_mode" | "enter_key_hint" => TY_U64_ID,
        "aria_description" => nullable(TY_STRING_ID),
        _ => return None,
    })
}

#[test]
fn intrinsic_schema_drives_all_wire_hints() {
    for &prop in schema::BuiltinProp::ALL {
        let name = prop.as_str();
        assert_eq!(schema::AuthoringSchema::intrinsic(name), Some(prop));
        let ty = property_type(name);
        assert_eq!(ty, prop.abi_type(), "{name}");
        assert_eq!(
            ty.map(super::types::base),
            prop.domain().abi_type(),
            "{name}"
        );
        if let Some(ty) = ty {
            assert_eq!(super::types::optional(ty), prop.nullable(), "{name}");
        }
        assert!(!prop.summary().trim().is_empty());
    }
}
