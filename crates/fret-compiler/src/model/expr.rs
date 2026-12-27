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
    Some(match n {
        "w" | "h" | "size" | "len" => TY_SIZE_SPEC_ID,
        "padding"
        | "pad"
        | "pad_x"
        | "pad_y"
        | "pad_start"
        | "pad_end"
        | "pad_top"
        | "pad_bottom"
        | "gap"
        | "gap_x"
        | "gap_y"
        | "width"
        | "height"
        | "radius"
        | "offset"
        | "offset_x"
        | "offset_y"
        | "spread"
        | "font_size"
        | "letter_spacing"
        | "extent"
        | "min"
        | "max"
        | "blur"
        | "backdrop_blur"
        | "filter_blur"
        | "margin"
        | "margin_x"
        | "margin_y"
        | "margin_start"
        | "margin_end"
        | "margin_top"
        | "margin_bottom"
        | "inset"
        | "inset_start"
        | "inset_end"
        | "inset_top"
        | "inset_bottom"
        | "row_gap"
        | "column_gap"
        | "border_width"
        | "border_x_width"
        | "border_y_width"
        | "border_start_width"
        | "border_end_width"
        | "border_left_width"
        | "border_right_width"
        | "border_top_width"
        | "border_bottom_width"
        | "radius_start"
        | "radius_end"
        | "radius_top"
        | "radius_bottom"
        | "radius_top_start"
        | "radius_top_end"
        | "radius_bottom_start"
        | "radius_bottom_end"
        | "hit_slop"
        | "x"
        | "y" => TY_LENGTH_ID,
        "color" | "border_color" | "tint" | "fill" => TY_COLOR_ID,
        "text_gradient" | "border_gradient" => nullable(TY_GRADIENT_ID),
        "fallback_color" => nullable(TY_COLOR_ID),
        "min_lines" | "font_weight" | "max_lines" | "iterations_count" | "grid_col"
        | "grid_row" | "col_span" | "row_span" | "max_length" => TY_INT_ID,
        "caret_blink_ms" | "visible_chars" => nullable(TY_INT_ID),
        "aspect_ratio" | "visible_ratio" | "radial_fill" | "backdrop_saturation" => {
            nullable(TY_NUMBER_ID)
        }
        "opacity" | "scale" | "scale_x" | "scale_y" | "inset_scale" | "origin_x" | "origin_y" => {
            TY_NUMBER_ID
        }
        "ratio" | "corner_smoothing" => TY_RATIO_ID,
        "line_height" => TY_RATIO_SCALE_ID,
        "rotate" | "radial_start_angle" => TY_ANGLE_ID,
        "font_family" => TY_STRING_ID,
        "path" => nullable(TY_STRING_ID),
        "lang" | "text_effect" | "color_matrix" | "filter" => nullable(TY_STRING_ID),
        "duration" | "delay" => TY_DURATION_ID,
        "src" => TY_ASSET_IMAGE_ID,
        "texture" | "fallback_texture" => nullable(TY_ASSET_IMAGE_ID),
        "dense"
        | "reverse"
        | "cross_stretch"
        | "selectable"
        | "remember"
        | "select_all_on_focus"
        | "deselect_on_focus_loss"
        | "middle_mouse_paste"
        | "primary_enter_submit"
        | "clear_on_escape"
        | "omit_center"
        | "radial_clockwise"
        | "mirror_rtl" => TY_BOOL_ID,
        "ime_purpose" | "input_mode" | "enter_key_hint" | "a11y" | "role" | "a11y_role"
        | "a11y_live" | "aria_live" | "bg_clip" | "border_style" => TY_U64_ID,
        "a11y_label"
        | "aria_label"
        | "a11y_description"
        | "aria_description"
        | "a11y_keyshortcuts"
        | "aria_keyshortcuts"
        | "aria_roledescription" => nullable(TY_STRING_ID),
        "aria_hidden" | "aria_invalid" | "a11y_invalid" | "aria_busy" => TY_BOOL_ID,
        "aria_expanded" | "aria_pressed" | "aria_required" => nullable(TY_BOOL_ID),
        "aria_errormessage" | "aria_orientation" | "aria_sort" | "forward_focus" | "clear_text" => {
            nullable(TY_U64_ID)
        }
        "touch_action" | "safe_area" | "fill_rule" | "stroke_linecap" | "stroke_linejoin" => {
            TY_U64_ID
        }
        "stroke_width" => TY_LENGTH_ID,
        _ => return None,
    })
}
