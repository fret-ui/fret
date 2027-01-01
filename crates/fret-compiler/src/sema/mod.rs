//! Typed HIR semantic resolution and component summaries.
//!
//! Every analysis in this module consumes only [`crate::hir`] arenas, [`crate::hir::ItemTree`],
//! [`crate::hir::ModuleSnapshot`], and [`crate::query::QueryDb`] queries.

pub(crate) mod arguments;
pub mod component;
mod declarations;
pub mod expr;
pub mod lut;
pub mod resolve;
pub(crate) mod tags;
pub mod types;

pub use component::{
    ComponentContract, ComponentSummary, EventFieldSummary, FlowCardinality, ForwardedRootSummary,
    OutputSummary, ParamSummary, ScopeContract, SlotContractSummary, SlotHostSemantics,
    WrappedControllerSummary,
};
pub(crate) use declarations::UniqueDeclTable;
pub use expr::{BindingTarget, BodyCheckOutput, TypedBody};
pub use resolve::{
    BusMemberSummary, ConstSummary, EnumSummary, FnParamSummary, FnSummary, HirResolver,
    ModuleItemTable, ModuleScope, ModuleSemantics, ResolvedBinding, ResolvedNamespace,
    ResolvedSymbol, SemaUniverse, SkinSummary, StructFieldSummary, StructSummary, ThemeSummary,
    TokenSchemaSummary, TokenSlotSummary, TypeAliasSummary,
};
pub use types::{ConstValue, NominalDef, NominalOrigin, TypeArena, TypeError, TypeId, TypeKind};

use crate::hir::{
    BodyHir, CapRef, ExprId, Handle, HirArg, HirExpr, HirStmt, HirType, Mapped, ModuleSnapshot,
    Nominal, OwnerId, Slice, wire_table::CONTROLLERS,
};
use fret_loader::schema::{
    BuiltinProp, CAP_A11Y, CAP_BOX_LAYOUT, CAP_COMPOSITE, CAP_CONTROL, CAP_HIT, CAP_LAYOUT,
    CAP_MOTION, CAP_PAINT, CAP_PLACEMENT, CAP_SURFACE, CAP_TRANSFORM, CAP_TYPOGRAPHY,
};

/// Pair each explicit tuple pattern with its field. A rest consumes exactly
/// the gap between the prefix and the suffix, including an empty gap.
pub(crate) fn tuple_patterns(
    body: &BodyHir,
    block: crate::hir::Block,
    arity: usize,
) -> Option<Vec<(usize, Handle<crate::hir::HirPattern>)>> {
    let items = body.block(block)?;
    let mut pairs = Vec::with_capacity(items.len());
    let mut index = 0;
    let mut rest = false;
    for &item in items {
        let HirStmt::Pattern(p) = item else {
            return None;
        };
        if matches!(body.patterns().get(p)?, crate::hir::HirPattern::Rest) {
            if rest {
                return None;
            }
            rest = true;
            index += arity.checked_sub(items.len() - 1)?;
        } else {
            pairs.push((index, p));
            index += 1;
        }
    }
    (index == arity).then_some(pairs)
}

// Edges refine an axis in either order, but only within one direct segment.
#[derive(Default)]
pub(crate) struct InsetSegment([u8; 4]);

impl InsetSegment {
    pub(crate) fn write(
        &mut self,
        name: &str,
        mut set: impl FnMut(usize) -> Option<()>,
    ) -> Option<()> {
        let slots = BuiltinProp::inset_slots(name)?;
        let rank = if slots.len() == 1 { 2 } else { 1 };
        for &slot in slots {
            let seen = &mut self.0[slot];
            if *seen & rank != 0 {
                return None;
            }
            if rank > *seen {
                set(slot)?;
            }
            *seen |= rank;
        }
        Some(())
    }
}

/// Deterministically sorts and deduplicates compiler diagnostics by
/// `(path, span, code, severity, message)`.
pub fn sort_dedup_diagnostics(diagnostics: &mut Vec<crate::CompilerDiagnostic>) {
    diagnostics.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.span.cmp(&b.span))
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| (a.severity as u8).cmp(&(b.severity as u8)))
            .then_with(|| a.message.cmp(&b.message))
    });
    diagnostics.dedup_by(|a, b| {
        a.code == b.code
            && a.severity == b.severity
            && a.path == b.path
            && a.span == b.span
            && a.message == b.message
    });
}

/// Reconstructs a `::`-joined path spelling from a path expression inside a body.
pub(crate) fn body_path_string(body: &BodyHir, expr_id: ExprId) -> Option<String> {
    let names = match *body.exprs().get(unwrap_group(body, expr_id))? {
        HirExpr::Ident(sym) => return body.text(sym).map(str::to_owned),
        HirExpr::Path(segs) => segs.get(body.names())?,
        HirExpr::Specialized(path) => body.paths().get(path)?.segments.get(body.names())?,
        HirExpr::TokenRef(segs, ns) => segs.get(body.names())?.get(..=usize::from(ns))?,
        _ => return None,
    };
    let mut out = String::new();
    for (i, &sym) in names.iter().enumerate() {
        if i != 0 {
            out.push_str("::");
        }
        out.push_str(body.text(sym)?);
    }
    Some(out)
}

/// Extracts explicit turbofish type arguments from a specialized path expression.
pub(crate) fn path_type_args(body: &BodyHir, expr_id: ExprId) -> Vec<Handle<HirType>> {
    let Some(HirExpr::Specialized(path_id)) = body.exprs().get(expr_id) else {
        return Vec::new();
    };
    let Some(path) = body.paths().get(*path_id) else {
        return Vec::new();
    };
    let Some(apps) = body.block(path.arguments) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for stmt in apps {
        if let HirStmt::ApplyAt(_, block) = *stmt {
            for item in body.block(block).unwrap_or_default() {
                if let HirStmt::Type(ty) = *item {
                    result.push(ty);
                }
            }
        }
    }
    result
}

/// Extracts the path spelling of a nominal node or type head.
pub(crate) fn nominal_name(body: &BodyHir, nominal: Nominal) -> Option<String> {
    match nominal {
        Nominal::Name(sym) => body.text(sym).map(str::to_owned),
        Nominal::Path(expr) => body_path_string(body, expr),
    }
}

/// Extracts explicit turbofish type arguments on a nominal node or type head.
pub(crate) fn nominal_type_args(body: &BodyHir, nominal: Nominal) -> Vec<Handle<HirType>> {
    match nominal {
        Nominal::Name(_) => Vec::new(),
        Nominal::Path(expr) => path_type_args(body, expr),
    }
}

/// Unwraps any parenthesized expression layers in a body.
pub(crate) fn unwrap_group(body: &BodyHir, mut expr: ExprId) -> ExprId {
    while let Some(HirExpr::Group(inner)) = body.exprs().get(expr) {
        expr = *inner;
    }
    expr
}

/// Returns the dot-member identifier when an expression is a dot-enum literal.
pub(crate) fn dot_member_name(body: &BodyHir, expr: ExprId) -> Option<&str> {
    let expr = unwrap_group(body, expr);
    if let Some(HirExpr::DotMember { name, .. }) = body.exprs().get(expr) {
        body.text(*name)
    } else {
        None
    }
}

/// Decodes a quoted or raw string literal token spelling.
pub(crate) fn decode_literal_string(raw: &str) -> Option<String> {
    fret_syntax::decode_string_literal(raw)
}

fn token_key(raw: &str) -> String {
    if raw.starts_with('"') || raw.starts_with("r#") || raw.starts_with("r\"") {
        decode_literal_string(raw).unwrap_or_else(|| raw.to_owned())
    } else {
        raw.to_owned()
    }
}

/// Encode one path segment for summary keys and references.
pub(crate) fn token_key_segment(raw: &str) -> String {
    let decoded = token_key(raw);
    // Quote path syntax inside a segment so embedded dots never become group boundaries.
    if decoded.contains(['.', '"', '\\']) {
        format!(".{decoded:?}")
    } else {
        format!(".{decoded}")
    }
}

/// Splits a numeric candidate token into its numeric prefix and unit suffix.
pub(crate) fn split_numeric(text: &str) -> Option<(&str, &str)> {
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '_')))
        .unwrap_or(text.len());
    Some((text.get(..end)?, text.get(end..)?))
}

/// Parses a hex color literal (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`) into linear-ish sRGB channel bits.
pub(crate) fn parse_color_literal(raw: &str) -> Option<[u32; 4]> {
    let hex = raw.strip_prefix('#')?;
    let nibble = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let pair = |a: u8, b: u8| -> Option<f32> {
        let hi = nibble(a)?;
        let lo = nibble(b)?;
        Some(f32::from((hi << 4) | lo) / 255.0)
    };
    let bytes = hex.as_bytes();
    let rgba = match bytes.len() {
        3 => [
            pair(bytes[0], bytes[0])?,
            pair(bytes[1], bytes[1])?,
            pair(bytes[2], bytes[2])?,
            1.0,
        ],
        4 => [
            pair(bytes[0], bytes[0])?,
            pair(bytes[1], bytes[1])?,
            pair(bytes[2], bytes[2])?,
            pair(bytes[3], bytes[3])?,
        ],
        6 => [
            pair(bytes[0], bytes[1])?,
            pair(bytes[2], bytes[3])?,
            pair(bytes[4], bytes[5])?,
            1.0,
        ],
        8 => [
            pair(bytes[0], bytes[1])?,
            pair(bytes[2], bytes[3])?,
            pair(bytes[4], bytes[5])?,
            pair(bytes[6], bytes[7])?,
        ],
        _ => return None,
    };
    Some(rgba.map(f32::to_bits))
}

/// Maps a style capability identifier to its ABI bitmask.
pub(crate) fn cap_bit(name: &str) -> Option<u16> {
    Some(match name {
        "Surface" => CAP_SURFACE,
        "Control" => CAP_CONTROL,
        "Layout" => CAP_LAYOUT,
        "Placement" => CAP_PLACEMENT,
        "BoxLayout" => CAP_BOX_LAYOUT,
        "Paint" => CAP_PAINT,
        "Composite" => CAP_COMPOSITE,
        "Typography" => CAP_TYPOGRAPHY,
        "Transform" => CAP_TRANSFORM,
        "Motion" => CAP_MOTION,
        "A11y" => CAP_A11Y,
        "Hit" => CAP_HIT,
        _ => return None,
    })
}

/// Resolves a slice of capability names into a bitmask and any unrecognized capability handles.
pub(crate) fn resolve_caps(
    body: &BodyHir,
    caps: Slice<CapRef>,
) -> (u16, Vec<(Handle<CapRef>, String)>) {
    let mut mask = 0u16;
    let mut unknown = Vec::new();
    let values = caps.get(body.caps().values()).unwrap_or_default();
    for (offset, cap) in values.iter().enumerate() {
        let name = body.text(cap.name).unwrap_or_default();
        if let Some(bit) = cap_bit(name) {
            mask |= bit;
        } else if let Some(handle) = body
            .caps()
            .iter()
            .nth(caps.start() + offset)
            .map(|(h, _)| h)
        {
            unknown.push((handle, name.to_owned()));
        }
    }
    (mask, unknown)
}

pub(crate) fn root_caps(key: &str) -> u16 {
    if crate::model::nodes::radius(key) {
        CAP_PAINT
    } else {
        BuiltinProp::from_name(key).map_or(0, BuiltinProp::root_caps)
    }
}
/// Authored border fields and the atomic root properties they write.
pub(crate) fn border_fields(key: &str) -> Option<[(&'static str, &'static str); 3]> {
    let (width, color) = match key {
        "border" => ("border_width", "border_color"),
        "border_start" => ("border_start_width", "border_start_color"),
        "border_end" => ("border_end_width", "border_end_color"),
        "border_top" => ("border_top_width", "border_top_color"),
        "border_bottom" => ("border_bottom_width", "border_bottom_color"),
        _ => return None,
    };
    Some([
        ("color", color),
        ("style", "border_style"),
        ("width", width),
    ])
}

pub(crate) fn root_exclusion_keys(name: &str, mask: u16) -> impl Iterator<Item = &str> {
    root_keys(name).filter(move |key| root_caps(key) & mask != 0)
}

pub(crate) fn root_keys(key: &str) -> impl Iterator<Item = &str> {
    let aliases: &[&str] = match key {
        "radius_start" => &["radius_top_start", "radius_bottom_start"],
        "radius_end" => &["radius_top_end", "radius_bottom_end"],
        "radius_top" => &["radius_top_start", "radius_top_end"],
        "radius_bottom" => &["radius_bottom_start", "radius_bottom_end"],
        "pad" | "padding" => &[
            "pad",
            "padding",
            "pad_x",
            "pad_y",
            "pad_top",
            "pad_bottom",
            "pad_start",
            "pad_end",
        ],
        _ => &[],
    };
    aliases
        .iter()
        .copied()
        .chain(aliases.is_empty().then_some(key))
        .chain(
            border_fields(key)
                .into_iter()
                .flatten()
                .map(|(_, atom)| atom),
        )
}
/// Computes the capability mask required by a property assignment over HIR.
pub(crate) fn property_caps_hir(body: &BodyHir, prop_name: &str, expr: Option<ExprId>) -> u16 {
    if crate::model::nodes::radius(prop_name) {
        return CAP_PAINT;
    }
    let prop = BuiltinProp::from_name(prop_name);
    let caps = prop.map_or(0, BuiltinProp::mod_caps);
    if matches!(
        prop,
        Some(
            BuiltinProp::Border
                | BuiltinProp::BorderStart
                | BuiltinProp::BorderEnd
                | BuiltinProp::BorderTop
                | BuiltinProp::BorderBottom
        )
    ) && let Some(expr_id) = expr
        && let Some(HirExpr::Record(args)) = body.exprs().get(unwrap_group(body, expr_id))
    {
        args.get(body.args())
            .unwrap_or_default()
            .iter()
            .fold(0u16, |mask, arg| {
                mask | match arg {
                    HirArg::Named(key, _) => match body.text(*key) {
                        Some("color" | "style") => CAP_PAINT,
                        Some("width") => CAP_BOX_LAYOUT,
                        _ => caps,
                    },
                    HirArg::Spread(_) => caps,
                    _ => 0,
                }
            })
    } else {
        caps
    }
}

/// Resolves a `wraps headless::*` path against the canonical 50-controller wire table and
/// built-in native controllers.
pub(crate) fn resolve_controller_tag(wraps_path: &str) -> Option<(Option<u8>, &'static str)> {
    let rest = wraps_path.strip_prefix("headless::").unwrap_or(wraps_path);
    let head = rest.split("::").next().unwrap_or(rest);
    if let Some(spec) = CONTROLLERS
        .iter()
        .find(|spec| spec.name == head || spec.tag == head)
    {
        return Some((Some(spec.id.0), spec.tag));
    }
    let tag = match head {
        "TextInput" | "text_input" | "text-input" => "text_input",
        "TextArea" | "text_area" | "text-area" => "text_area",
        "MenuItem" | "menu_item" => "menu_item",
        "MenuItemCheckbox" | "menu_item_checkbox" => "menu_item_checkbox",
        "MenuItemRadio" | "menu_item_radio" => "menu_item_radio",
        _ => return None,
    };
    Some((None, tag))
}

/// Resolves a checked diagnostic byte range for an owner-qualified record inside `snapshot`.
pub(crate) fn checked_span<T: crate::hir::BodyRecord + Mapped>(
    snapshot: &ModuleSnapshot,
    owner: OwnerId,
    handle: Handle<T>,
) -> Option<(u32, u32)> {
    let qualified = owner.qualify(snapshot, handle)?;
    let range = snapshot.range(qualified)?;
    Some((range.start, range.end))
}

/// Resolves the checked declaration byte range for `owner` inside `snapshot`.
pub(crate) fn owner_span(snapshot: &ModuleSnapshot, owner: OwnerId) -> Option<(u32, u32)> {
    if snapshot.file() != owner.file {
        return None;
    }
    let range = snapshot.item_range(owner.local)?;
    Some((range.start, range.end))
}

/// Computes a deterministic 64-bit BLAKE3 digest for semantic summary fingerprints.
pub(crate) fn hash_bytes_64(bytes: &[u8]) -> u64 {
    crate::blake3_64(bytes)
}

pub(crate) fn rule_branches<'a>(
    b: &'a BodyHir,
    r: &'a crate::hir::RuleArm,
) -> impl Iterator<Item = (Option<ExprId>, crate::hir::Block)> + 'a {
    std::iter::once((Some(r.condition), r.effects)).chain(
        r.branches
            .get(b.branches().values())
            .unwrap_or_default()
            .iter()
            .map(|br| (br.condition, br.effects)),
    )
}
pub(crate) fn rule_blocks(b: &BodyHir, s: HirStmt) -> Vec<crate::hir::Block> {
    match s {
        HirStmt::Rule(id) => b
            .rules()
            .get(id)
            .into_iter()
            .flat_map(|r| rule_branches(b, r).map(|(_, a)| a))
            .collect(),
        HirStmt::SkinMatch(id) => b
            .skin_matches()
            .get(id)
            .and_then(|m| b.block(m.arms))
            .unwrap_or_default()
            .iter()
            .filter_map(|s| {
                if let HirStmt::Control(crate::hir::Control::Arm, a) = *s {
                    Some(a)
                } else {
                    None
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Omitted bounds and preference mean zero, fit and unbounded, respectively.
pub(crate) fn size_clamp(
    name: &str,
    args: &[crate::hir::HirArg],
) -> Option<[Option<crate::hir::ExprId>; 3]> {
    use crate::hir::HirArg::Value;
    Some(match (name, args) {
        ("clamp", [Value(a), Value(b), Value(c)]) => [Some(*a), Some(*b), Some(*c)],
        ("at_least", [Value(a), Value(b)]) => [Some(*a), Some(*b), None],
        ("at_most", [Value(c)]) => [None, None, Some(*c)],
        ("at_most", [Value(b), Value(c)]) => [None, Some(*b), Some(*c)],
        _ => return None,
    })
}
