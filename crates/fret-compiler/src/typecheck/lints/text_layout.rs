//! Single-line control alignment and text scaling checks.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::length_tokens::LengthTokens;
use super::sizing::{
    Axis, Sizing, SkinValue, SourcedValue, classify, inline_property, main_axis, resting_property,
    skin_property,
};
use super::{
    AstNode, Expr, Lints, Source, actual, actual_value, ast, component_call, component_root,
    decorative, dot, flow_roots, is_true, literal, measure, name, skins, ungroup, wraps_lines,
};

fn value(property: Option<SkinValue<'_>>) -> Option<SourcedValue<'_>> {
    match property? {
        SkinValue::Value(value) => Some(value),
        SkinValue::Unknown => None,
    }
}

struct Style<'a, 'n> {
    source: Source<'a>,
    node: &'n ast::Node,
    skin: &'n [skins::Item<'a>],
}

impl<'a> Style<'a, '_> {
    fn get(&self, keys: &[&str]) -> Option<SkinValue<'a>> {
        inline_property(self.node, keys)
            .map(|value| SkinValue::Value((self.source, value)))
            .or_else(|| skin_property(self.skin, keys))
    }

    fn keyword(&self, keys: &[&str]) -> Option<String> {
        dot(&value(self.get(keys))?.1)
    }
}

fn multiline<'a>(node: &ast::Node, style: impl Fn(&[&str]) -> Option<SourcedValue<'a>>) -> bool {
    if let Some((origin, lines)) = style(&["max_lines"])
        && let Some((lines, "")) = measure(origin, &lines)
    {
        return lines > 1.0;
    }
    if style(&["truncate"]).is_some_and(|(_, value)| {
        dot(&value).as_deref() == Some("ellipsis") || is_true(Some(value))
    }) {
        return false;
    }
    let explicit_break = text_value(node)
        .as_ref()
        .and_then(literal)
        .and_then(|token| fret_syntax::decode_string_literal(token.text()))
        .is_some_and(|text| text.contains(['\n', '\r']));
    let keyword = |keys: &[&str]| style(keys).and_then(|(_, expression)| dot(&expression));
    explicit_break
        || keyword(&["overflow", "overflow_y"]).as_deref() == Some("clip")
            && keyword(&["overflow_wrap"]).as_deref() == Some("anywhere")
}

pub(super) fn text_value(node: &ast::Node) -> Option<Expr> {
    actual(node, "text")
        .or_else(|| actual(node, "content"))
        .or_else(|| actual(node, "value"))
        .or_else(|| {
            node.actuals()?
                .arguments()
                .find(|arg| arg.key().is_none())
                .and_then(|arg| actual_value(&arg))
        })
}

fn narrow_bar(tokens: &LengthTokens<'_>, source: Source<'_>, parent: &ast::Node) -> bool {
    if !matches!(
        parent.name().map(name).as_deref(),
        Some("row" | "flow" | "button" | "base_button")
    ) || wraps_lines(parent)
        || main_axis(parent) == Some(Axis::Block)
    {
        return false;
    }
    [&["h", "size"][..], &["max_h"][..]]
        .into_iter()
        .any(|keys| {
            let Some((origin, height)) = value(resting_property(source, parent, keys)) else {
                return false;
            };
            let bound = clamp_args(height.clone()).map_or(height, |[_, _, max]| max);
            tokens.all(origin, &bound, |(height, unit)| {
                unit == "dp" && height <= 40.0
            })
        })
}

fn unconstrained(style: Style<'_, '_>) -> bool {
    let lines = style.get(&["max_lines"]);
    let truncate = style.get(&["truncate"]);
    if matches!(lines, Some(SkinValue::Unknown)) || matches!(truncate, Some(SkinValue::Unknown)) {
        return false;
    }
    !value(lines).is_some_and(|(source, expr)| measure(source, &expr) == Some((1.0, "")))
        && !value(truncate).is_some_and(|(_, expr)| is_true(Some(expr)))
}

fn fixed_dp(tokens: &LengthTokens<'_>, source: Source<'_>, value: &Expr) -> bool {
    let fixed = |value| tokens.all(source, value, |(_, unit)| matches!(unit, "dp" | "px"));
    if fixed(value) {
        return true;
    }
    let Some([min, target, max]) = clamp_args(value.clone()) else {
        return false;
    };
    fixed(&min)
        && (fixed(&max) && tokens.same(source, &min, &max)
            || fixed(&target) && (fixed(&max) || dot(&max).as_deref() == Some("unbounded")))
}

fn clamp_args(value: Expr) -> Option<[Expr; 3]> {
    let Expr::Call(call) = ungroup(value)? else {
        return None;
    };
    (call.name().map(name).as_deref() == Some("clamp")).then_some(())?;
    let mut args = call.arguments().filter_map(|arg| arg.value());
    Some([args.next()?, args.next()?, args.next()?])
}

fn any_height(source: Source<'_>, value: Expr, test: &impl Fn(Source<'_>, Expr) -> bool) -> bool {
    match ungroup(value) {
        Some(Expr::Ternary(conditional)) => skins::Bindings::default()
            .ternary_branches(&conditional)
            .any(|branch| any_height(source, branch, test)),
        Some(value) => test(source, value),
        None => false,
    }
}

fn control_height(tokens: &LengthTokens<'_>, source: Source<'_>, value: Expr) -> bool {
    let tall = |value| {
        tokens.all(source, value, |(height, unit)| {
            matches!(unit, "dp" | "px") && height >= 24.0 || unit == "rem" && height > 0.0
        })
    };
    if let Some([min, target, max]) = clamp_args(value.clone()) {
        tall(&min) || tall(&target) && (dot(&max).as_deref() == Some("unbounded") || tall(&max))
    } else {
        tall(&value)
    }
}

fn top_pinning_height(tokens: &LengthTokens<'_>, source: Source<'_>, height: Expr) -> bool {
    if let Some([min, target, max]) = clamp_args(height.clone()) {
        return tokens.same(source, &min, &max)
            || any_height(source, target, &|source, value| {
                top_pinning_height(tokens, source, value)
            });
    }
    matches!(
        classify(source, height.clone()).kind,
        Sizing::Fixed | Sizing::Stretch
    ) || tokens.all(source, &height, |(_, unit)| {
        matches!(unit, "dp" | "px" | "rem")
    })
}

pub(super) fn native_leaf<'a>(
    mut source: Source<'a>,
    node: &ast::Node,
) -> Option<(Source<'a>, ast::Node)> {
    let mut node = node.clone();
    for _ in 0..32 {
        if matches!(node.name().map(name).as_deref(), Some("text" | "icon")) {
            return Some((source, node));
        }
        let (origin, component) = component_call(source, &node)?;
        if component.wraps().is_some() {
            return None;
        }
        node = component_root(&component)?;
        source = origin;
    }
    None
}

fn label_leaf(source: Source<'_>, node: &ast::Node) -> Option<bool> {
    let (origin, root) = native_leaf(source, node)?;
    match root.name().map(name).as_deref() {
        Some("icon") => Some(false),
        Some("text")
            if !multiline(node, |keys| value(resting_property(source, node, keys)))
                && !multiline(&root, |keys| value(resting_property(origin, &root, keys))) =>
        {
            Some(true)
        }
        _ => None,
    }
}

fn unaligned_control(
    style: &Style<'_, '_>,
    tag: &str,
    interactive: bool,
    children: &[ast::Node],
) -> bool {
    let horizontal = matches!(tag, "row" | "button" | "base_button");
    if !(horizontal || matches!(tag, "col" | "box" | "frame")) || wraps_lines(style.node) {
        return false;
    }
    // Painted horizontal pills can be passive. General page layout can have
    // the same height, so require either interaction or pill chrome.
    if !interactive
        && !(horizontal
            && !style.skin.is_empty()
            && style.get(&["bg"]).is_some()
            && style.get(&["radius"]).is_some())
    {
        return false;
    }
    let explicitly_top = match style.get(&["align", "align_y"]) {
        None => false,
        Some(SkinValue::Value((_, value)))
            if matches!(dot(&value).as_deref(), Some("start" | "stretch")) =>
        {
            true
        }
        _ => return false,
    };
    let mut label_count = 0;
    let mut unaligned = false;
    for child in children {
        if let Some(text) = label_leaf(style.source, child) {
            label_count += 1;
            let keyword = |keys: &[&str]| {
                value(resting_property(style.source, child, keys))
                    .and_then(|(_, value)| dot(&value))
            };
            let self_aligned = matches!(
                keyword(&["self_align_y", "self_align"]).as_deref(),
                Some("center" | "end")
            ) || keyword(&["anchor"]).is_some_and(|anchor| {
                anchor == "center" || anchor.starts_with("bottom") || anchor.starts_with("center_")
            });
            unaligned |= (!explicitly_top || text) && !self_aligned;
        } else if !decorative(child)
            && !matches!(
                child.name().map(name).as_deref(),
                Some("spacer" | "divider")
            )
        {
            return false;
        }
    }
    unaligned && (horizontal || label_count == 1)
}

impl Lints<'_, '_> {
    pub(super) fn text_layout(
        &mut self,
        node: &ast::Node,
        tag: &str,
        interactive: bool,
        parent: Option<&ast::Node>,
    ) {
        if !matches!(
            tag,
            "text"
                | "row"
                | "col"
                | "box"
                | "frame"
                | "flow"
                | "stack"
                | "grid"
                | "grid_lanes"
                | "button"
                | "base_button"
        ) {
            return;
        }
        let source = self.source;
        let tokens = self.length_tokens;
        let variants = actual(node, "skin")
            .map_or_else(|| vec![Vec::new()], |skin| skins::variants(source, skin));
        let styles = || variants.iter().map(|skin| Style { source, node, skin });
        if tag == "text" {
            if parent.is_some_and(|parent| narrow_bar(tokens, source, parent))
                && text_value(node).is_some_and(|expr| literal(&expr).is_none())
                && styles().any(unconstrained)
            {
                self.emit(
                    "narrow_single_line_text",
                    node.syntax(),
                    "give dynamic text in this narrow bar max_lines: 1 or truncate: true",
                );
            }
            let parent_axis = parent.and_then(main_axis);
            let align: &[&str] = match parent_axis {
                Some(Axis::Block) => &[],
                Some(Axis::Inline) => &[
                    "self_align_y",
                    "self_cross_align",
                    "self_align",
                    "align_self",
                ],
                None if parent
                    .and_then(|node| node.name().map(name))
                    .is_some_and(|tag| {
                        matches!(
                            tag.as_str(),
                            "grid"
                                | "grid_lanes"
                                | "row"
                                | "stack"
                                | "box"
                                | "frame"
                                | "button"
                                | "base_button"
                        )
                    }) =>
                {
                    &[
                        "self_align_y",
                        "self_cross_align",
                        "self_align",
                        "align_self",
                    ]
                }
                None => &["self_align_y"],
            };
            if styles().any(|style| {
                (style.keyword(align).as_deref() == Some("stretch")
                    || conditional_stretch(&style, align))
                    && !multiline(node, |keys| value(style.get(keys)))
            }) {
                self.emit(
                    "stretched_text_leaf",
                    node.syntax(),
                    "use self_align_y: .center or center the intrinsic text in a parent container",
                );
            }
            if styles().any(|style| {
                value(style.get(&["h", "size"])).is_some_and(|(origin, height)| {
                    any_height(origin, height, &|source, value| {
                        top_pinning_height(tokens, source, value)
                    })
                }) && !multiline(node, |keys| value(style.get(keys)))
            }) {
                self.emit(
                    "fixed_height_text_leaf",
                    node.syntax(),
                    "size a parent container and center the intrinsic text leaf within it",
                );
            }
            return;
        }
        let Some(body) = node.body() else { return };
        let children = flow_roots(body.syntax());
        if styles().any(|style| {
            value(style.get(&["h", "size"]))
                .into_iter()
                .chain(value(style.get(&["min_h"])))
                .any(|(origin, height)| {
                    any_height(origin, height, &|source, value| {
                        control_height(tokens, source, value)
                    })
                })
                && unaligned_control(&style, tag, interactive, &children)
        }) {
            self.emit(
                "unaligned_sized_container",
                node.syntax(),
                "center the label or icon vertically with align_y: .center",
            );
        }
        // Both overflow shorthands write the block slot. A fixed maximum is
        // equally constraining even when the preferred height is intrinsic.
        if styles().any(|style| {
            style.keyword(&["overflow", "overflow_y"]).as_deref() == Some("clip")
                && value(style.get(&["h", "size"]))
                    .into_iter()
                    .chain(value(style.get(&["max_h"])))
                    .any(|(origin, height)| {
                        any_height(origin, height, &|source, value| {
                            fixed_dp(tokens, source, &value)
                        })
                    })
        }) && children.iter().any(|child| {
            native_leaf(source, child)
                .and_then(|(_, leaf)| leaf.name().map(name))
                .as_deref()
                == Some("text")
        }) {
            self.emit("clipped_fixed_dp_text_container", node.syntax(), "let the clipped text container grow with accessibility text scale using .fit or a text-relative height");
        }
    }
}

fn conditional_stretch(style: &Style<'_, '_>, keys: &[&str]) -> bool {
    use super::craft::guards::{Guard, properties};

    if keys.is_empty() {
        return false;
    }
    let mut stretched = false;
    let mut check = |property: ast::Property, _guard: &Guard| {
        stretched |= super::key(property.key()).is_some_and(|key| keys.contains(&key.as_str()))
            && property
                .value()
                .is_some_and(|value| dot(&value).as_deref() == Some("stretch"));
    };
    let guard = Guard::default();
    // Resting values are resolved through Style::get, including inline overrides.
    let inline = style
        .node
        .items()
        .filter_map(|item| ast::WhenBlock::cast(item.syntax().clone()));
    properties(
        inline.map(|when| when.syntax().clone()),
        &guard,
        &skins::Bindings::default(),
        0,
        &mut check,
    );
    for (index, item) in style.skin.iter().enumerate() {
        if let Some(syntax) = &item.syntax
            && let Some(when) = ast::WhenBlock::cast(syntax.clone())
            && when
                .condition()
                .is_some_and(|condition| item.bindings.guard(condition, &|_| None) != Some(true))
        {
            properties(
                std::iter::once(syntax.clone()),
                &guard,
                &item.bindings,
                index + 1,
                &mut check,
            );
        }
    }
    stretched
}
