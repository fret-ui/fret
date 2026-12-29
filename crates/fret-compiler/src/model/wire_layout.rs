//! Size and alignment of ABI v1 wire values.

use super::types::{Ty, Types, base, optional};
use fret_loader::*;

pub(crate) fn wire_layout(types: &Types, ty: Ty, depth: usize) -> Option<(u32, u16)> {
    if depth > 128 {
        return None;
    }
    if optional(ty) {
        let (size, align) = wire_layout(types, base(ty), depth + 1)?;
        return Some((size.checked_add(u32::from(align))?, align));
    }
    if let Some(inner) = types.secret_inner(ty) {
        return wire_layout(types, inner, depth + 1);
    }
    if let Some(nominal) = types.get(ty) {
        if nominal.kind == NominalTypeKind::KeyedTable {
            return Some((8, 8));
        }
        if nominal.kind == NominalTypeKind::List || nominal.adapter {
            return Some((16, 8));
        }
        let mut size = 0u32;
        let mut align = 1u16;
        for (_, ty) in &nominal.members {
            let (child_size, child_align) = wire_layout(types, *ty, depth + 1)?;
            align = align.max(child_align);
            size = if nominal.kind == NominalTypeKind::Enum {
                size.max(child_size)
            } else {
                size.checked_next_multiple_of(u32::from(child_align))?
                    .checked_add(child_size)?
            };
        }
        if nominal.kind == NominalTypeKind::Enum {
            align = align.max(2);
            size = size
                .checked_next_multiple_of(u32::from(align))?
                .checked_add(u32::from(align))?;
        }
        return Some((size.checked_next_multiple_of(u32::from(align))?, align));
    }
    Some(match ty {
        TY_BOOL_ID => (1, 1),
        TY_COLOR_ID => (16, 4),
        TY_STRING_ID | TY_RICH_SPAN_ID | TY_RICH_TEXT_ID => (16, 8),
        TY_ASSET_ICON_ID | TY_ASSET_IMAGE_ID | TY_ASSET_CUE_ID | TY_ASSET_FONT_ID
        | TY_ASSET_CURSOR_ID => (16, 1),
        _ => (8, 8),
    })
}
