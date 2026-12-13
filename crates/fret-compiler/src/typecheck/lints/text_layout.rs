//! Single-line control alignment and text scaling checks.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::sizing::{Sizing, SkinValue, classify, resting_property};
use super::{
    AstNode, Expr, Lints, Source, actual, actual_value, ast, component_call, component_root, dot,
    flow_roots, is_true, literal, measure, name, ungroup,
};

fn property<'a>(source: Source<'a>, node: &ast::Node, keys: &[&str]) -> Option<(Source<'a>, Expr)> {
    match resting_property(source, node, keys)? {
        SkinValue::Value(value) => Some(value),
        SkinValue::Unknown => None,
    }
}

fn keyword(source: Source<'_>, node: &ast::Node, keys: &[&str]) -> Option<String> {
    property(source, node, keys).and_then(|(_, value)| dot(&value))
}

fn clips_height(source: Source<'_>, node: &ast::Node) -> bool {
    // overflow writes both axes, while overflow_y writes the block axis only.
    keyword(source, node, &["overflow", "overflow_y"]).as_deref() == Some("clip")
}

fn multiline(source: Source<'_>, node: &ast::Node) -> bool {
    if let Some((origin, lines)) = property(source, node, &["max_lines"])
        && let Some((lines, "")) = measure(origin, &lines)
    {
        return lines > 1.0;
    }
    if !clips_height(source, node)
        || property(source, node, &["truncate"]).is_some_and(|(_, value)| is_true(Some(value)))
    {
        return false;
    }
    let copy = actual(node, "text")
        .or_else(|| actual(node, "content"))
        .or_else(|| actual(node, "value"))
        .or_else(|| {
            node.actuals()?
                .arguments()
                .find(|arg| arg.key().is_none())
                .and_then(|arg| actual_value(&arg))
        });
    matches!(
        keyword(source, node, &["overflow_wrap"]).as_deref(),
        Some("anywhere" | "normal")
    ) || copy
        .as_ref()
        .and_then(literal)
        .and_then(|token| fret_syntax::decode_string_literal(token.text()))
        .is_some_and(|text| text.contains('\n'))
}

fn fixed_dp(source: Source<'_>, value: &Expr) -> bool {
    if measure(source, value).is_some_and(|(_, unit)| matches!(unit, "dp" | "px")) {
        return true;
    }
    let Some([min, target, max]) = clamp_args(value.clone()) else {
        return false;
    };
    let min = measure(source, &min);
    let max_bound = measure(source, &max);
    match (min, max_bound) {
        (Some((min, unit @ ("dp" | "px"))), Some((max, upper_unit)))
            if unit == upper_unit && min == max =>
        {
            true
        }
        (Some((_, "dp" | "px")), _) => {
            let dp_max = max_bound.is_some_and(|(_, unit)| matches!(unit, "dp" | "px"));
            (dp_max || dot(&max).as_deref() == Some("unbounded"))
                && measure(source, &target).is_some_and(|(_, unit)| matches!(unit, "dp" | "px"))
        }
        _ => false,
    }
}

fn clamp_args(value: Expr) -> Option<[Expr; 3]> {
    let Expr::Call(call) = ungroup(value)? else {
        return None;
    };
    (call.name().map(name).as_deref() == Some("clamp")).then_some(())?;
    let mut args = call.arguments().filter_map(|arg| arg.value());
    Some([args.next()?, args.next()?, args.next()?])
}

// A single sizing expression can choose a different layout for each variant.
fn any_height(source: Source<'_>, value: Expr, test: &impl Fn(Source<'_>, Expr) -> bool) -> bool {
    match ungroup(value) {
        Some(Expr::Ternary(conditional)) => conditional
            .operands()
            .skip(1)
            .any(|branch| any_height(source, branch, test)),
        Some(value) => test(source, value),
        None => false,
    }
}

fn control_height(source: Source<'_>, value: Expr) -> bool {
    let tall = |expr: &Expr| {
        measure(source, expr).is_some_and(|(height, unit)| {
            matches!(unit, "dp" | "px") && height >= 24.0 || unit == "rem" && height > 0.0
        })
    };
    if let Some([min, target, max]) = clamp_args(value.clone()) {
        tall(&min) || tall(&target) && (dot(&max).as_deref() == Some("unbounded") || tall(&max))
    } else {
        tall(&value)
    }
}

fn top_pinning_height(source: Source<'_>, height: Expr) -> bool {
    if let Some([_, target, _]) = clamp_args(height.clone()) {
        return any_height(source, target, &top_pinning_height);
    }
    matches!(
        classify(source, height).kind,
        Sizing::Fixed | Sizing::Stretch
    )
}

fn label_leaf(source: Source<'_>, node: &ast::Node) -> Option<bool> {
    match node.name().map(name).as_deref() {
        Some("text") if !multiline(source, node) => Some(true),
        Some("icon") => Some(false),
        _ => {
            let (_, component) = component_call(source, node)?;
            (component_root(&component)?.name().map(name).as_deref() == Some("icon"))
                .then_some(false)
        }
    }
}

fn unaligned_control(
    source: Source<'_>,
    node: &ast::Node,
    tag: &str,
    interactive: bool,
    children: &[ast::Node],
) -> bool {
    let horizontal = matches!(tag, "row" | "button" | "base_button");
    if !(horizontal || matches!(tag, "col" | "box" | "frame"))
        || is_true(actual(node, "wrap"))
        || children.is_empty()
        || !horizontal && children.len() != 1
    {
        return false;
    }
    // Sized, painted pill skins can be passive. Use both paint and shape as
    // evidence before treating a passive horizontal label row as control chrome.
    if !interactive
        && !(horizontal
            && actual(node, "skin").is_some()
            && property(source, node, &["bg"]).is_some()
            && property(source, node, &["radius"]).is_some())
    {
        return false;
    }
    let Some(labels) = children
        .iter()
        .map(|child| label_leaf(source, child))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let explicitly_top = match resting_property(source, node, &["align", "align_y"]) {
        None => false,
        Some(SkinValue::Value((_, value)))
            if matches!(dot(&value).as_deref(), Some("start" | "stretch")) =>
        {
            true
        }
        _ => return false,
    };
    let unset_child_alignment = |child| {
        resting_property(source, child, &["self_align_y", "self_align", "anchor"]).is_none()
    };
    children
        .iter()
        .zip(labels)
        .any(|(child, text)| (!explicitly_top || text) && unset_child_alignment(child))
}

impl Lints<'_, '_> {
    pub(super) fn text_layout(&mut self, node: &ast::Node, tag: &str, interactive: bool) {
        let source = self.source;
        if tag == "text" {
            if let Some((origin, height)) = property(source, node, &["h", "size"])
                && any_height(origin, height, &top_pinning_height)
                && !multiline(source, node)
            {
                self.emit(
                    "fixed_height_text_leaf",
                    node.syntax(),
                    "size a parent container and center the intrinsic text leaf within it",
                );
            }
            return;
        }
        if !matches!(
            tag,
            "row" | "col" | "box" | "frame" | "flow" | "stack" | "grid" | "button" | "base_button"
        ) {
            return;
        }
        let height = property(source, node, &["h", "size"]);
        let sized = height
            .as_ref()
            .is_some_and(|(origin, height)| any_height(*origin, height.clone(), &control_height))
            || property(source, node, &["min_h"])
                .is_some_and(|(origin, min)| control_height(origin, min));
        let clips_text = clips_height(source, node)
            && height
                .into_iter()
                .chain(property(source, node, &["max_h"]))
                .any(|(origin, height)| {
                    any_height(origin, height, &|source, value| fixed_dp(source, &value))
                });
        if !sized && !clips_text {
            return;
        }
        let children = node
            .body()
            .map_or_else(Vec::new, |body| flow_roots(body.syntax()));
        if sized && unaligned_control(source, node, tag, interactive, &children) {
            self.emit(
                "unaligned_sized_container",
                node.syntax(),
                "center the label or icon vertically with align_y: .center",
            );
        }
        if clips_text
            && children
                .iter()
                .any(|child| child.name().map(name).as_deref() == Some("text"))
        {
            self.emit(
                "clipped_fixed_dp_text_container",
                node.syntax(),
                "let the clipped text container grow with accessibility text scale using .fit or a text-relative height",
            );
        }
    }
}
