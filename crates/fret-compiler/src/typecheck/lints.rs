//! Source lints for `@fret(1)` layout, presentation cost, and accessibility.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use fret_syntax::ast::{self, AstNode, Expr};
use fret_syntax::{BuiltinDirective, SyntaxKind as K, SyntaxNode};

use crate::{CompilerDiagnostic, PackageManifest, linker::LinkedProgram};

use super::super::nodes::{Controller, RootController, controller_stale_config_alias};
use super::{
    CAP_LAYOUT, CAP_TYPOGRAPHY, Source, actual, actual_value, branches, directives, dot,
    has_directive, key, literal, measure, milliseconds, name, named_argument, property_caps,
    slots::{Fill, fills, flow_roots},
    ungroup,
};

struct Lints<'a, 'd> {
    source: Source<'a>,
    manifest: &'a PackageManifest,
    path: &'a str,
    repeated: Vec<(u32, u32)>,
    diagnostics: &'d mut Vec<CompilerDiagnostic>,
}

impl Lints<'_, '_> {
    fn emit(&mut self, rule: &str, node: &SyntaxNode, message: &'static str) {
        let range = node.range();
        self.diagnostics.extend(CompilerDiagnostic::from_lint(
            &self.manifest.lints,
            rule,
            self.path,
            Some((range.start, range.end)),
            message,
        ));
    }

    fn in_repeated_scope(&self, node: &SyntaxNode) -> bool {
        let range = node.range();
        let at = self
            .repeated
            .partition_point(|(start, _)| *start <= range.start);
        at.checked_sub(1)
            .and_then(|index| self.repeated.get(index))
            .is_some_and(|(_, end)| range.end <= *end)
    }
}

fn merged_ranges(mut spans: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    spans.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in spans {
        if let Some((_, previous_end)) = merged.last_mut()
            && start <= *previous_end
        {
            *previous_end = (*previous_end).max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn rtl_locale(locale: &str) -> bool {
    let mut parts = locale.split('-');
    let language = parts.next().unwrap_or_default().to_ascii_lowercase();
    if let Some(script) = parts
        .take_while(|part| part.len() > 1)
        .find(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return matches!(
            script.to_ascii_lowercase().as_str(),
            "arab" | "hebr" | "thaa" | "syrc" | "nkoo" | "adlm" | "rohg" | "mand" | "samr"
        );
    }
    matches!(
        language.as_str(),
        "ar" | "arc"
            | "ckb"
            | "dv"
            | "fa"
            | "he"
            | "iw"
            | "ks"
            | "nqo"
            | "ps"
            | "sd"
            | "syr"
            | "ug"
            | "ur"
            | "yi"
    )
}

fn rtl_package(manifest: &PackageManifest) -> bool {
    manifest.i18n.as_ref().is_some_and(|i18n| {
        i18n.locales.iter().any(|locale| rtl_locale(locale))
            || i18n
                .canonical
                .rsplit('/')
                .next()
                .and_then(|file| file.strip_suffix(".ftl"))
                .is_some_and(rtl_locale)
    })
}

fn physical_edge(property: &str, value: &Expr) -> bool {
    if property == "anchor" {
        return dot(value)
            .is_some_and(|name| name.split('_').any(|part| matches!(part, "left" | "right")));
    }
    if ["pad_", "padding_", "margin_", "border_", "radius_"]
        .iter()
        .any(|prefix| property.starts_with(prefix))
        && property
            .split('_')
            .any(|part| matches!(part, "left" | "right"))
    {
        return true;
    }
    matches!(
        property,
        "pad" | "padding" | "margin" | "border" | "radius" | "bg_image"
    ) && value
        .syntax()
        .descendants()
        .filter_map(ast::RecordField::cast)
        .any(|field| matches!(key(field.key()).as_deref(), Some("left" | "right")))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Inline,
    Block,
}

impl Axis {
    const BOTH: [Self; 2] = [Self::Inline, Self::Block];

    fn key(self) -> &'static str {
        match self {
            Self::Inline => "w",
            Self::Block => "h",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sizing {
    Auto,
    Fit,
    FlexFit,
    Stretch,
    Fixed,
    Relative,
    Unknown,
}

#[derive(Clone, Copy)]
struct Size {
    kind: Sizing,
    min: Option<(f64, &'static str)>,
    max: Option<(f64, &'static str)>,
    zero_min: bool,
}

impl Size {
    fn plain(kind: Sizing) -> Self {
        Self {
            kind,
            min: None,
            max: None,
            zero_min: true,
        }
    }

    fn empty_stretch(self) -> bool {
        self.kind == Sizing::Stretch && self.min.is_none_or(|(min, _)| min <= 0.0)
    }

    fn shrinkable(self) -> bool {
        matches!(self.kind, Sizing::Auto | Sizing::Stretch | Sizing::FlexFit) && self.zero_min
    }

    fn definite(self) -> bool {
        matches!(
            self.kind,
            Sizing::Fixed | Sizing::Relative | Sizing::Stretch
        )
    }

    fn short_touch_target(self) -> bool {
        self.max.is_some_and(|(max, unit)| {
            unit == "dp"
                && max < 44.0
                && self
                    .min
                    .is_none_or(|(min, unit)| (unit == "dp" || min == 0.0) && min < 44.0)
        })
    }
}

fn classify(source: Source<'_>, expression: Expr) -> Size {
    let Some(expression) = ungroup(expression) else {
        return Size::plain(Sizing::Unknown);
    };
    if let Some(member) = dot(&expression) {
        return Size::plain(match member.as_str() {
            "auto" => Sizing::Auto,
            "fit" => Sizing::Fit,
            "fill" => Sizing::Stretch,
            "split_lead" => Sizing::Fixed,
            _ => Sizing::Unknown,
        });
    }
    if let Expr::Call(call) = &expression {
        match call.name().map(name).as_deref() {
            Some("flex_fit") => return Size::plain(Sizing::FlexFit),
            Some("clamp") => {
                let mut args = call.arguments().filter_map(|arg| arg.value());
                if let (Some(minimum), Some(preferred), Some(maximum)) =
                    (args.next(), args.next(), args.next())
                {
                    let min = measure(source, &minimum);
                    let preferred = classify(source, preferred);
                    return Size {
                        kind: preferred.kind,
                        min,
                        max: measure(source, &maximum),
                        zero_min: preferred.zero_min && nonpositive(source, &minimum),
                    };
                }
            }
            _ => {}
        }
    }
    if let Some((value, unit)) = measure(source, &expression) {
        return match unit {
            "fr" => Size::plain(Sizing::Stretch),
            "%" => Size::plain(Sizing::Relative),
            "dp" | "px" | "rem" | "vw" | "vh" | "vmin" | "vmax" => Size {
                kind: Sizing::Fixed,
                max: Some((value, unit)),
                ..Size::plain(Sizing::Fixed)
            },
            "" if value == 0.0 => Size {
                kind: Sizing::Fixed,
                max: Some((0.0, "dp")),
                ..Size::plain(Sizing::Fixed)
            },
            _ => Size::plain(Sizing::Unknown),
        };
    }
    Size::plain(Sizing::Unknown)
}

fn nonpositive(source: Source<'_>, value: &Expr) -> bool {
    measure(source, value).is_some_and(|(value, _)| value <= 0.0)
        || matches!(ungroup(value.clone()), Some(Expr::Call(call))
        if call.name().map(name).as_deref() == Some("max")
            && call.arguments().filter_map(|arg| arg.value()).all(|arg| {
                measure(source, &arg).is_some_and(|(value, _)| value <= 0.0)
            }))
}

type SourcedValue<'a> = (Source<'a>, Expr);

enum SkinValue<'a> {
    Value(SourcedValue<'a>),
    Unknown,
}

fn skin_expr_value<'a>(
    source: Source<'a>,
    value: Expr,
    properties: &[&str],
    budget: &mut usize,
) -> Option<SkinValue<'a>> {
    match ungroup(value)? {
        Expr::Name(value) => skin_value(source, &name(value.name()?), properties, budget),
        Expr::Call(value) => skin_value(source, &name(value.name()?), properties, budget),
        Expr::List(list) => list
            .items()
            .filter_map(|item| match item {
                ast::ListItem::Value(value) => skin_expr_value(source, value, properties, budget),
                ast::ListItem::Spread(_) => Some(SkinValue::Unknown),
            })
            .last(),
        Expr::Literal(value) if value.value().is_some_and(|token| token.text() == "null") => None,
        _ => Some(SkinValue::Unknown),
    }
}

fn skin_value<'a>(
    source: Source<'a>,
    skin: &str,
    properties: &[&str],
    budget: &mut usize,
) -> Option<SkinValue<'a>> {
    if *budget == 0 {
        return Some(SkinValue::Unknown);
    }
    *budget -= 1;
    let (source, definition) = source.resolve(skin)?;
    ast::Skin::cast(definition.clone())?
        .body()?
        .items()
        .filter_map(|item| {
            if let Some(spread) = ast::SkinSpread::cast(item.syntax().clone()) {
                return skin_value(source, &name(spread.name()?), properties, budget);
            }
            let property = ast::Property::cast(item.syntax().clone())?;
            if !properties.contains(&key(property.key())?.as_str()) {
                return None;
            }
            Some(SkinValue::Value((source, property.value()?)))
        })
        .last()
}

fn spacer_size(source: Source<'_>, node: &ast::Node) -> Size {
    let len = actual(node, "len").or_else(|| {
        node.actuals()
            .iter()
            .flat_map(ast::Actuals::arguments)
            .find(|arg| arg.key().is_none())
            .and_then(|arg| actual_value(&arg))
    });
    match len {
        Some(value) => classify(source, value),
        None => Size::plain(Sizing::Stretch),
    }
}

#[derive(Clone, Default)]
struct LayoutProps<'a> {
    axes: [Option<SourcedValue<'a>>; 2],
    skin: Option<SourcedValue<'a>>,
    anchor: Option<SourcedValue<'a>>,
    aspect_ratio: Option<SourcedValue<'a>>,
    display: Option<SourcedValue<'a>>,
}

impl<'a> LayoutProps<'a> {
    fn resolve(source: Source<'a>, node: &ast::Node, caller: &Self) -> Self {
        let mut props = Self::default();
        for item in node.actuals().iter().flat_map(ast::Actuals::items) {
            match item {
                ast::PropertyArgument::Argument(arg) => {
                    let (Some(property), Some(value)) = (key(arg.key()), actual_value(&arg)) else {
                        continue;
                    };
                    let value = Some((source, value));
                    match property.as_str() {
                        "w" => props.axes[0] = value,
                        "h" => props.axes[1] = value,
                        "size" => props.axes = [value.clone(), value],
                        "skin" => props.skin = value,
                        "anchor" => props.anchor = value,
                        "aspect_ratio" => props.aspect_ratio = value,
                        "display" => props.display = value,
                        _ => {}
                    }
                }
                ast::PropertyArgument::Spread(_) => {
                    for (axis, value) in props.axes.iter_mut().zip(&caller.axes) {
                        if value.is_some() {
                            axis.clone_from(value);
                        }
                    }
                    for (property, value) in [
                        (&mut props.skin, &caller.skin),
                        (&mut props.anchor, &caller.anchor),
                        (&mut props.aspect_ratio, &caller.aspect_ratio),
                        (&mut props.display, &caller.display),
                    ] {
                        if value.is_some() {
                            property.clone_from(value);
                        }
                    }
                }
            }
        }
        props
    }

    fn size(&self, axis: Axis) -> Size {
        if let Some((source, value)) = &self.axes[axis as usize] {
            classify(*source, value.clone())
        } else if self
            .anchor
            .as_ref()
            .and_then(|(_, value)| dot(value))
            .as_deref()
            == Some("fill")
        {
            Size::plain(Sizing::Stretch)
        } else {
            match self.skin_value(&[axis.key(), "size"]) {
                Some(SkinValue::Value((source, value))) => classify(source, value),
                Some(SkinValue::Unknown) => Size::plain(Sizing::Unknown),
                None => Size::plain(Sizing::Auto),
            }
        }
    }

    fn skin_value(&self, properties: &[&str]) -> Option<SkinValue<'a>> {
        let (source, value) = self.skin.as_ref()?;
        skin_expr_value(*source, value.clone(), properties, &mut 1024)
    }

    fn aspect_ratio(&self) -> Option<SourcedValue<'a>> {
        self.aspect_ratio
            .clone()
            .or_else(|| match self.skin_value(&["aspect_ratio"])? {
                SkinValue::Value(ratio) => Some(ratio),
                SkinValue::Unknown => None,
            })
    }

    fn display(&self) -> Option<String> {
        self.display.as_ref().and_then(|(_, value)| dot(value))
    }
}

fn positive_aspect_ratio((source, value): &SourcedValue<'_>) -> bool {
    measure(*source, value)
        .is_some_and(|(value, unit)| unit.is_empty() && value.is_finite() && value > 0.0)
}

fn node_size(
    source: Source<'_>,
    node: &ast::Node,
    props: &LayoutProps<'_>,
    axis: Axis,
    parent_main: Option<Axis>,
) -> Size {
    if node.name().map(name).as_deref() == Some("spacer") && parent_main == Some(axis) {
        spacer_size(source, node)
    } else {
        props.size(axis)
    }
}

fn main_axis(node: &ast::Node) -> Option<Axis> {
    match node.name().map(name)?.as_str() {
        "row" => Some(Axis::Inline),
        "col" => Some(Axis::Block),
        "scroll_view" => match actual(node, "axis").as_ref().and_then(dot).as_deref() {
            Some("both") => None,
            Some("x") => Some(Axis::Inline),
            _ => Some(Axis::Block),
        },
        "flow" => match actual(node, "dir").as_ref().and_then(dot).as_deref() {
            Some("col") => Some(Axis::Block),
            Some("row") => Some(Axis::Inline),
            _ => None,
        },
        _ => None,
    }
}

fn component_call<'a>(
    source: Source<'a>,
    node: &ast::Node,
) -> Option<(Source<'a>, ast::Component)> {
    let (source, definition) = source.resolve(&name(node.name()?))?;
    Some((source, ast::Component::cast(definition.clone())?))
}

fn component_root(component: &ast::Component) -> Option<ast::Node> {
    let mut roots = flow_roots(component.body()?.syntax());
    if roots.len() == 1 { roots.pop() } else { None }
}

fn scroll_axes(node: &ast::Node) -> [bool; 2] {
    match actual(node, "axis").as_ref().and_then(dot).as_deref() {
        Some("x") => [true, false],
        Some("y") => [false, true],
        Some("both") => [true, true],
        // A computed axis can scroll in either dimension. A missing axis defaults to y.
        _ => [actual(node, "axis").is_some(), true],
    }
}

fn shrinkable_scroll_child(mut source: Source<'_>, mut node: ast::Node, axes: [bool; 2]) -> bool {
    let mut caller = LayoutProps::default();
    for _ in 0..64 {
        let props = LayoutProps::resolve(source, &node, &caller);
        if let Some((callee_source, callee)) = component_call(source, &node) {
            let Some(root) = component_root(&callee) else {
                return false;
            };
            caller = props;
            source = callee_source;
            node = root;
            continue;
        }
        let sizes = Axis::BOTH.map(|axis| props.size(axis));
        return matches!(
            node.name().map(name).as_deref(),
            Some("row" | "col" | "flow" | "grid" | "stack" | "frame" | "box" | "scroll_view")
        ) && !matches!(props.display().as_deref(), Some("contents" | "none"))
            && sizes.iter().enumerate().any(|(axis, size)| {
                axes[axis]
                    && size.shrinkable()
                    && !(size.kind == Sizing::Auto
                        && sizes[1 - axis].definite()
                        && props
                            .aspect_ratio()
                            .as_ref()
                            .is_some_and(positive_aspect_ratio))
            });
    }
    false
}

#[derive(Clone, Copy)]
struct Parent<'a> {
    node: &'a ast::Node,
    definite: [bool; 2],
    sizing: [Size; 2],
    cross_stretch: [bool; 2],
    has_spread: bool,
    has_grandparent: bool,
}

impl Parent<'_> {
    fn definite(self, axis: Axis) -> bool {
        self.definite[axis as usize]
            && !(main_axis(self.node).is_some_and(|main| main != axis)
                && is_true(actual(self.node, "wrap")))
    }

    fn cross_stretches(self, axis: Axis) -> bool {
        self.cross_stretch[axis as usize]
    }
}

fn is_true(expression: Option<Expr>) -> bool {
    expression
        .as_ref()
        .and_then(literal)
        .is_some_and(|value| value.text() == "true")
}

fn is_false(expression: Option<Expr>) -> bool {
    expression
        .as_ref()
        .and_then(literal)
        .is_some_and(|value| value.text() == "false")
}

fn is_a11y_relation_prop(name: &str) -> bool {
    matches!(
        name,
        "labelled_by"
            | "described_by"
            | "aria_labelled_by"
            | "aria_described_by"
            | "aria_labelledby"
            | "aria_describedby"
            | "aria_errormessage"
    )
}

fn expr_produces_string_literal(expression: &Expr) -> bool {
    let Some(expression) = ungroup(expression.clone()) else {
        return false;
    };
    match expression {
        Expr::Literal(lit) => lit
            .value()
            .is_some_and(|token| matches!(token.kind(), K::String | K::Raw)),
        Expr::Format(_) => true,
        Expr::Ternary(ternary) => ternary
            .operands()
            .skip(1)
            .any(|branch| expr_produces_string_literal(&branch)),
        Expr::Match(matched) => matched
            .arms()
            .filter_map(|arm| arm.value())
            .any(|branch| expr_produces_string_literal(&branch)),
        _ => false,
    }
}

fn container_cross_stretch(node: &ast::Node) -> [bool; 2] {
    let tag = node.name().map(name).unwrap_or_default();
    let stretch_prop = is_true(actual(node, "cross_stretch"))
        || actual(node, "align").as_ref().and_then(dot).as_deref() == Some("stretch");
    let align_x_stretch =
        actual(node, "align_x").as_ref().and_then(dot).as_deref() == Some("stretch");
    let align_y_stretch =
        actual(node, "align_y").as_ref().and_then(dot).as_deref() == Some("stretch");
    match tag.as_str() {
        "row" => [false, stretch_prop || align_y_stretch],
        "col" | "scroll_view" | "scroll" => [stretch_prop || align_x_stretch, false],
        "flow" => match main_axis(node) {
            Some(Axis::Block) => [stretch_prop || align_x_stretch, false],
            _ => [false, stretch_prop || align_y_stretch],
        },
        "grid" => [align_x_stretch, align_y_stretch],
        _ => [false, false],
    }
}

fn has_overlay_dismiss_event(syntax: &SyntaxNode) -> bool {
    syntax.children().filter_map(ast::On::cast).any(|on| {
        on.event()
            .and_then(|event| event.identifier())
            .is_some_and(|id| matches!(id.text(), "dismiss" | "open_change" | "close"))
    })
}

fn subtree_has_close_route(syntax: &SyntaxNode) -> bool {
    for desc in syntax.descendants() {
        if let Some(part) = ast::PartSpec::cast(desc.clone())
            && key(part.name()).as_deref() == Some("close")
        {
            return true;
        }
        if let Some(on) = ast::On::cast(desc)
            && on
                .event()
                .and_then(|event| event.identifier())
                .is_some_and(|id| {
                    matches!(
                        id.text(),
                        "dismiss" | "open_change" | "close" | "press" | "activate" | "click"
                    )
                })
        {
            return true;
        }
    }
    false
}

fn count_exclusive_parts(syntax: &SyntaxNode, target: &str) -> (usize, Option<SyntaxNode>) {
    match syntax.kind() {
        K::IfNode | K::MatchNode => branches(syntax)
            .map(|branch| branch.map_or((0, None), |body| count_exclusive_parts(&body, target)))
            .max_by_key(|(count, _)| *count)
            .unwrap_or((0, None)),
        K::Node => {
            let Some(node) = ast::Node::cast(syntax.clone()) else {
                return (0, None);
            };
            let mut total = 0usize;
            let mut duplicate = None;
            for part in node.parts() {
                if key(part.name()).as_deref() == Some(target) {
                    total += 1;
                    if total == 2 && duplicate.is_none() {
                        duplicate = Some(part.syntax().clone());
                    }
                }
            }
            if let Some(body) = node.body() {
                let (child_count, child_dup) = count_exclusive_parts(body.syntax(), target);
                if total == 1 && child_count >= 1 && duplicate.is_none() {
                    duplicate = child_dup.or_else(|| Some(body.syntax().clone()));
                } else if duplicate.is_none() {
                    duplicate = child_dup;
                }
                total += child_count;
            }
            (total, duplicate)
        }
        K::ComponentBody | K::Body | K::NodeBody | K::FillSlot | K::Slot => {
            let mut total = 0usize;
            let mut duplicate = None;
            for child in syntax.children() {
                let (count, child_dup) = count_exclusive_parts(&child, target);
                if total == 1 && count >= 1 && duplicate.is_none() {
                    duplicate = child_dup.or(Some(child));
                } else if duplicate.is_none() {
                    duplicate = child_dup;
                }
                total += count;
            }
            (total, duplicate)
        }
        _ => (0, None),
    }
}

fn split_pane_root_violation(syntax: &SyntaxNode) -> Option<SyntaxNode> {
    match syntax.kind() {
        K::Node => {
            let node = ast::Node::cast(syntax.clone())?;
            let tag = node.name().map(name).unwrap_or_default();
            if (tag == "flow" && !is_false(actual(&node, "wrap"))) || is_true(actual(&node, "wrap"))
            {
                return Some(node.syntax().clone());
            }
            None
        }
        K::IfNode | K::MatchNode => branches(syntax)
            .flatten()
            .find_map(|body| split_pane_root_violation(&body)),
        K::ComponentBody | K::Body => syntax
            .children()
            .find_map(|child| split_pane_root_violation(&child)),
        _ => None,
    }
}

fn inline_margin(source: Source<'_>, node: &ast::Node) -> bool {
    [
        "margin",
        "margin_x",
        "margin_start",
        "margin_end",
        "margin_left",
        "margin_right",
    ]
    .into_iter()
    .filter_map(|property| actual(node, property))
    .any(|value| measure(source, &value).is_none_or(|(number, _)| number != 0.0))
}

fn sibling_supports(source: Source<'_>, child: &ast::Node, parent: &ast::Node, axis: Axis) -> bool {
    parent.items().any(|item| match item.syntax().kind() {
        K::Node => ast::Node::cast(item.syntax().clone()).is_some_and(|sibling| {
            if sibling.syntax().range() == child.syntax().range()
                || has_directive(&sibling, BuiltinDirective::Portal)
            {
                return false;
            }
            let props = LayoutProps::resolve(source, &sibling, &LayoutProps::default());
            let size = node_size(source, &sibling, &props, axis, main_axis(parent));
            if size.kind == Sizing::Fixed || size.min.is_some_and(|(value, _)| value > 0.0) {
                return true;
            }
            match sibling.name().map(name).as_deref() {
                Some("text" | "rich_text" | "image" | "icon") => sibling
                    .actuals()
                    .iter()
                    .flat_map(ast::Actuals::arguments)
                    .next()
                    .and_then(|argument| actual_value(&argument))
                    .and_then(|value| literal(&value))
                    .and_then(|token| fret_syntax::decode_string_literal(token.text()))
                    .is_none_or(|text| !text.is_empty()),
                _ => sibling.items().any(|item| {
                    matches!(
                        item.syntax().kind(),
                        K::Node | K::Slot | K::ForNode | K::IfNode | K::MatchNode
                    )
                }),
            }
        }),
        // A projected or conditional sibling can supply intrinsic size.
        K::Slot | K::ForNode | K::IfNode | K::MatchNode => true,
        _ => false,
    })
}

fn split_bounds(source: Source<'_>, expression: Expr) -> bool {
    let Some(Expr::Record(value)) = ungroup(expression) else {
        return true;
    };
    let mut min = false;
    let mut max = false;
    let has_spread = value.spreads().next().is_some();
    for field in value.fields() {
        match key(field.key()).as_deref() {
            Some("min") => min = true,
            Some("max") => {
                max = field.value().is_some_and(|value| {
                    dot(&value).as_deref() != Some("unbounded")
                        && measure(source, &value).is_none_or(|(_, unit)| unit != "%")
                });
                if !max {
                    return false;
                }
            }
            _ => {}
        }
    }
    has_spread || (min && max)
}

fn builtin_role(tag: &str) -> Option<&'static str> {
    let tag = tag.rsplit("::").next()?.to_ascii_lowercase();
    Some(match tag.as_str() {
        "button" | "basebutton" | "base_button" | "iconbutton" | "icon_button" => "button",
        "checkbox" | "check_box" => "checkbox",
        "switch" | "toggle" => "switch",
        "slider" | "scrubnumber" | "scrub_number" => "slider",
        "textinput" | "text_input" | "secrettextinput" | "secret_text_input" | "textbox" => {
            "textbox"
        }
        "combobox" | "combo_box" => "combobox",
        "radiobutton" | "radio_button" => "radio",
        "tab" | "tabbutton" => "tab",
        _ => return None,
    })
}

fn decorative(node: &ast::Node) -> bool {
    actual(node, "a11y").as_ref().and_then(dot).as_deref() == Some("decorative")
        || is_true(actual(node, "aria_hidden"))
}

fn explicit_role(node: &ast::Node) -> Option<String> {
    ["role", "aria_role", "a11y_role"]
        .into_iter()
        .find_map(|property| actual(node, property))
        .or_else(|| {
            let Expr::Record(record) = ungroup(actual(node, "a11y")?)? else {
                return None;
            };
            record
                .fields()
                .find(|field| key(field.key()).as_deref() == Some("role"))?
                .value()
        })
        .as_ref()
        .and_then(dot)
}

fn node_role(source: Source<'_>, node: &ast::Node) -> Option<String> {
    if decorative(node) {
        return None;
    }
    if let Some(role) = explicit_role(node) {
        return builtin_role(&role).map(str::to_owned);
    }
    let tag = name(node.name()?);
    if let Some((_, component)) = source.resolve(&tag) {
        let controller = ast::Component::cast(component.clone())?
            .wraps()?
            .controller()
            .map(name)?;
        return builtin_role(&controller).map(str::to_owned);
    }
    builtin_role(&tag).map(str::to_owned)
}

fn pointer_handler(node: &ast::Node) -> bool {
    node.items()
        .filter_map(|item| ast::On::cast(item.syntax().clone()))
        .any(|on| {
            on.event()
                .and_then(|event| event.identifier())
                .is_some_and(|event| {
                    matches!(
                        event.text(),
                        "press" | "activate" | "click" | "tap" | "pointer_down" | "pointer_up"
                    )
                })
        })
}

fn interactive_role(node: &ast::Node) -> bool {
    explicit_role(node).is_some_and(|role| {
        matches!(
            role.as_str(),
            "button"
                | "link"
                | "checkbox"
                | "switch"
                | "radio"
                | "textbox"
                | "textarea"
                | "spinbutton"
                | "spin_button"
                | "slider"
                | "splitter"
                | "scrollbar"
                | "combobox"
                | "option"
                | "tab"
                | "menuitem"
                | "menu_item"
                | "menuitemcheckbox"
                | "menu_item_checkbox"
                | "menuitemradio"
                | "menu_item_radio"
        )
    })
}

fn leaf_controller(controller: Option<Controller>) -> bool {
    matches!(
        controller,
        Some(
            Controller::Button
                | Controller::HoldButton
                | Controller::TextEdit
                | Controller::Toggle
                | Controller::Switch
                | Controller::Checkbox
                | Controller::ScrollBar
                | Controller::MenuItem
                | Controller::MenuItemCheckbox
                | Controller::MenuItemRadio
                | Controller::InputCapture
        )
    )
}

fn composite_target(controller: Option<Controller>) -> bool {
    matches!(
        controller,
        Some(
            Controller::Slider
                | Controller::DragNumber
                | Controller::PinInput
                | Controller::Select
                | Controller::Combobox
                | Controller::Autocomplete
                | Controller::CheckboxGroup
                | Controller::RadioGroup
                | Controller::ToggleGroup
                | Controller::Tabs
                | Controller::Listbox
                | Controller::TreeView
                | Controller::RadialMenu
        )
    )
}

fn native_controller(component: &ast::Component) -> Option<Controller> {
    match RootController::declared(component)? {
        RootController::Native(controller) => Some(controller),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
enum InteractivePart<T> {
    #[default]
    None,
    Root,
    Part(T),
}

impl InteractivePart<String> {
    fn borrowed(&self) -> InteractivePart<&str> {
        match self {
            Self::None => InteractivePart::None,
            Self::Root => InteractivePart::Root,
            Self::Part(name) => InteractivePart::Part(name),
        }
    }
}

fn named_part(node: &ast::Node, part_name: &str) -> Option<InteractivePart<String>> {
    for part in node.parts() {
        if key(part.name()).as_deref() == Some(part_name) {
            return Some(
                key(part.inner_part()).map_or(InteractivePart::Root, InteractivePart::Part),
            );
        }
    }
    for part in node
        .items()
        .filter_map(|item| ast::ExportPart::cast(item.syntax().clone()))
    {
        if key(part.name()).as_deref() == Some(part_name) {
            return key(part.inner_part()).map(InteractivePart::Part);
        }
    }
    None
}

fn slot_has_part(slot: &ast::Slot, part: &str) -> bool {
    slot.arguments().is_some_and(|args| {
        args.arguments().any(|arg| {
            key(arg.key()).as_deref() == Some("part") && key(arg.part()).as_deref() == Some(part)
        })
    })
}

fn has_child_trigger(source: Source<'_>, syntax: &SyntaxNode) -> bool {
    if let Some(node) = ast::Node::cast(syntax.clone()) {
        if named_part(&node, "trigger").is_some() {
            return true;
        }
        let controller = component_call(source, &node).map_or_else(
            || node.name().and_then(|tag| Controller::for_tag(&name(tag))),
            |(_, component)| native_controller(&component),
        );
        return controller.is_none()
            && node
                .body()
                .is_some_and(|body| has_child_trigger(source, body.syntax()));
    }
    ast::Slot::cast(syntax.clone()).is_some_and(|slot| slot_has_part(&slot, "trigger"))
        || syntax
            .children()
            .any(|child| has_child_trigger(source, &child))
}

#[derive(Clone, Copy, Default)]
struct ControlLocation<'a> {
    wrapped_root: Option<Controller>,
    part: InteractivePart<&'a str>,
}

impl ControlLocation<'_> {
    fn owns_slot(self, slot: &ast::Slot) -> bool {
        match self.part {
            InteractivePart::None => false,
            InteractivePart::Root => true,
            InteractivePart::Part(part) => slot_has_part(slot, part),
        }
    }

    fn with_slot_root(mut self, owns_root: bool) -> Self {
        if owns_root {
            self.part = InteractivePart::Root;
        }
        self
    }
}

struct Interaction<'a> {
    owner: bool,
    target: bool,
    forwarded: InteractivePart<String>,
    descendants: ControlLocation<'a>,
}

fn interaction<'a>(
    source: Source<'_>,
    node: &ast::Node,
    is_call: bool,
    location: ControlLocation<'a>,
) -> Interaction<'a> {
    let native = location.wrapped_root.or_else(|| {
        (!is_call)
            .then(|| Controller::for_tag(&node.name().map(name)?))
            .flatten()
    });
    let native_part = match native {
        Some(Controller::CheckboxGroup | Controller::RadioGroup | Controller::ToggleGroup) => {
            Some("item")
        }
        Some(
            Controller::Button
            | Controller::HoldButton
            | Controller::Toggle
            | Controller::Switch
            | Controller::Checkbox
            | Controller::InputCapture,
        ) if named_part(node, "trigger").is_some()
            || node
                .body()
                .is_some_and(|body| has_child_trigger(source, body.syntax())) =>
        {
            Some("trigger")
        }
        _ => None,
    };
    let assigned = match location.part {
        InteractivePart::Root => Some(InteractivePart::Root),
        InteractivePart::Part(part) => named_part(node, part),
        InteractivePart::None => None,
    }
    .or_else(|| native_part.and_then(|part| named_part(node, part)));
    let native_root_owner = native_part.is_none() && leaf_controller(native);
    let focusable_action = !is_call
        && pointer_handler(node)
        && (is_true(actual(node, "focusable"))
            || actual(node, "focus_mode")
                .as_ref()
                .and_then(dot)
                .is_some_and(|mode| matches!(mode.as_str(), "all" | "click" | "accessibility")));
    let exposed = !decorative(node) && !has_directive(node, BuiltinDirective::AttachTo);
    let explicit_action = interactive_role(node) || focusable_action;
    let owner = exposed
        && (native_root_owner
            || explicit_action
            || matches!(assigned, Some(InteractivePart::Root)));
    let forwarded = if is_call && exposed {
        assigned.unwrap_or_else(|| match native_part {
            Some(part) => InteractivePart::Part(part.to_owned()),
            None if native_root_owner => InteractivePart::Root,
            None => InteractivePart::None,
        })
    } else {
        InteractivePart::None
    };
    let part = match (owner, native_part, native, location.part) {
        (false, Some(part), _, _) | (false, None, None, InteractivePart::Part(part)) => {
            InteractivePart::Part(part)
        }
        _ => InteractivePart::None,
    };
    Interaction {
        owner,
        target: exposed && (explicit_action || leaf_controller(native) || composite_target(native)),
        forwarded,
        descendants: ControlLocation {
            wrapped_root: None,
            part,
        },
    }
}

#[derive(Clone, Copy, Default)]
struct ChildContext {
    scroll_axes: [bool; 2],
    interactive_ancestor: bool,
}

impl ChildContext {
    fn merge(&mut self, other: Self) {
        self.interactive_ancestor |= other.interactive_ancestor;
        for (axis, inherited) in self.scroll_axes.iter_mut().zip(other.scroll_axes) {
            *axis |= inherited;
        }
    }

    fn inside_native(mut self, node: &ast::Node, props: &LayoutProps<'_>) -> Self {
        if props.display().as_deref() != Some("contents") {
            self.scroll_axes = if node.name().map(name).as_deref() == Some("scroll_view") {
                scroll_axes(node)
            } else {
                [false; 2]
            };
        }
        self
    }
}

fn virtual_loop(node: &SyntaxNode) -> bool {
    ast::ForNode::cast(node.clone())
        .and_then(|loop_node| loop_node.source())
        .and_then(|source| source.virtualization())
        .is_some()
}

struct FillScope<'a, 's> {
    source: Source<'a>,
    fills: &'s [Fill],
    outer: Option<&'s Self>,
    location: ControlLocation<'s>,
    caller_props: &'s LayoutProps<'a>,
}

#[derive(Clone, Copy)]
struct CompositionFlow<'a, 's> {
    context: ChildContext,
    location: ControlLocation<'s>,
    caller_props: &'s LayoutProps<'a>,
    find_target: bool,
    depth: usize,
}

#[derive(Clone, Copy, Default)]
struct SlotContext {
    inherited: ChildContext,
    owns_root: bool,
}

struct Composition {
    slots: BTreeMap<String, SlotContext>,
    has_target: bool,
    remaining: usize,
}

impl Composition {
    fn inspect_component<'a>(
        &mut self,
        source: Source<'a>,
        component: &ast::Component,
        scope: &FillScope<'a, '_>,
        mut flow: CompositionFlow<'a, '_>,
    ) {
        if flow.depth >= 64 {
            return;
        }
        flow.depth += 1;
        flow.location.wrapped_root = native_controller(component);
        if let Some(body) = component.body() {
            self.inspect(source, body.syntax(), scope, flow);
        }
    }

    fn inspect<'a>(
        &mut self,
        source: Source<'a>,
        syntax: &SyntaxNode,
        scope: &FillScope<'a, '_>,
        mut flow: CompositionFlow<'a, '_>,
    ) {
        let Some(remaining) = self.remaining.checked_sub(1) else {
            return;
        };
        self.remaining = remaining;
        match syntax.kind() {
            K::Node => {
                let Some(node) = ast::Node::cast(syntax.clone()) else {
                    return;
                };
                if has_directive(&node, BuiltinDirective::Portal) {
                    flow.context = ChildContext::default();
                    flow.find_target = false;
                }
                let callee = component_call(source, &node);
                let target = interaction(source, &node, callee.is_some(), flow.location);
                self.has_target |= flow.find_target && target.target;
                flow.context.interactive_ancestor |= target.owner;
                flow.location = target.descendants;
                if let Some((callee_source, callee)) = callee {
                    let fills = fills(&node);
                    if !fills.is_empty() || flow.find_target && !self.has_target {
                        let nested = FillScope {
                            source,
                            fills: &fills,
                            outer: Some(scope),
                            location: flow.location,
                            caller_props: flow.caller_props,
                        };
                        let props = LayoutProps::resolve(source, &node, flow.caller_props);
                        self.inspect_component(
                            callee_source,
                            &callee,
                            &nested,
                            CompositionFlow {
                                location: ControlLocation {
                                    part: target.forwarded.borrowed(),
                                    ..Default::default()
                                },
                                caller_props: &props,
                                ..flow
                            },
                        );
                    }
                } else if let Some(body) = node.body() {
                    let props = LayoutProps::resolve(source, &node, flow.caller_props);
                    flow.context = flow.context.inside_native(&node, &props);
                    self.inspect(source, body.syntax(), scope, flow);
                }
            }
            K::Slot => {
                let Some(slot) = ast::Slot::cast(syntax.clone()) else {
                    return;
                };
                let owns_root = flow.location.owns_slot(&slot);
                let name = key(slot.key()).unwrap_or_default();
                if let Some(fill) = scope.fills.iter().find(|fill| fill.name == name) {
                    if let Some(outer) = scope.outer {
                        for syntax in &fill.nodes {
                            self.inspect(
                                scope.source,
                                syntax,
                                outer,
                                CompositionFlow {
                                    location: scope.location.with_slot_root(owns_root),
                                    caller_props: scope.caller_props,
                                    ..flow
                                },
                            );
                        }
                    } else {
                        // The local walk diagnoses the caller's own nodes at their source sites.
                        let context = self.slots.entry(name).or_default();
                        context.inherited.merge(flow.context);
                        context.owns_root |= owns_root;
                    }
                } else if let Some(body) = slot.body() {
                    flow.location = flow.location.with_slot_root(owns_root);
                    self.inspect(source, body.syntax(), scope, flow);
                }
            }
            K::Body
            | K::NodeBody
            | K::ComponentBody
            | K::IfNode
            | K::ElseNode
            | K::MatchNode
            | K::NodeArm
            | K::ForNode => {
                if virtual_loop(syntax) {
                    flow.context.scroll_axes = [false; 2];
                }
                for child in syntax.children() {
                    self.inspect(source, &child, scope, flow);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
struct Layout<'a> {
    parent: Option<Parent<'a>>,
    context: ChildContext,
    location: ControlLocation<'a>,
    rtl: bool,
    split: bool,
    component_has_open_dismiss: bool,
}

impl Lints<'_, '_> {
    fn walk_layout(&mut self, container: &SyntaxNode, layout: Layout<'_>) {
        for child in container.children() {
            match child.kind() {
                K::Node => {
                    if let Some(node) = ast::Node::cast(child) {
                        self.node(&node, layout);
                    }
                }
                K::Body
                | K::IfNode
                | K::ElseNode
                | K::MatchNode
                | K::NodeArm
                | K::ForNode
                | K::Slot
                | K::FillSlot => {
                    let mut child_layout = layout;
                    if let Some(slot) = ast::Slot::cast(child.clone()) {
                        child_layout.location = layout
                            .location
                            .with_slot_root(layout.location.owns_slot(&slot));
                    }
                    if virtual_loop(&child) {
                        child_layout.context.scroll_axes = [false; 2];
                    }
                    self.walk_layout(&child, child_layout);
                }
                _ => {}
            }
        }
    }

    fn node<'a>(&mut self, node: &'a ast::Node, mut layout: Layout<'a>) {
        let is_portal = has_directive(node, BuiltinDirective::Portal);
        if is_portal {
            layout.parent = None;
            layout.context = ChildContext::default();
            layout.split = false;
        }
        let source = self.source;
        let tag = node.name().map(name).unwrap_or_default();
        let parent = layout.parent;
        let parent_main = parent.and_then(|parent| main_axis(parent.node));
        let caller_props = LayoutProps::default();
        let props = LayoutProps::resolve(source, node, &caller_props);
        let sizes = Axis::BOTH.map(|axis| node_size(source, node, &props, axis, parent_main));
        let mut definite = Axis::BOTH.map(|axis| match sizes[axis as usize].kind {
            Sizing::Fixed => true,
            Sizing::Stretch | Sizing::Relative => parent.is_none_or(|parent| parent.definite(axis)),
            Sizing::Auto => {
                parent.is_some_and(|parent| parent.definite(axis) && parent.cross_stretches(axis))
            }
            _ => false,
        });
        let site = node.syntax();
        if layout.context.scroll_axes.into_iter().any(|axis| axis)
            && shrinkable_scroll_child(source, node.clone(), layout.context.scroll_axes)
        {
            self.emit(
                "shrinkable_scroll_child",
                site,
                "give this scroll content container .fit or a definite size on each scroll axis",
            );
        }
        if Controller::for_tag(&tag) == Some(Controller::SplitPane) && is_true(actual(node, "wrap"))
        {
            self.emit(
                "incompatible_controller_topology",
                site,
                "SplitPane requires a non-wrapping linear layout instead of wrap: true",
            );
        }
        for arg in node.actuals().iter().flat_map(ast::Actuals::arguments) {
            if let (Some(prop_key), Some(expr)) = (key(arg.key()), actual_value(&arg))
                && is_a11y_relation_prop(&prop_key)
                && expr_produces_string_literal(&expr)
            {
                self.emit(
                    "invalid_a11y_relation_ref",
                    arg.syntax(),
                    "accessibility relation properties expect a scoped &handle reference rather than a string literal",
                );
            }
        }
        for item in node
            .items()
            .filter(|item| item.syntax().kind() == K::WhenBlock)
        {
            for property in item.syntax().descendants().filter_map(ast::Property::cast) {
                if let (Some(prop_key), Some(expr)) = (key(property.key()), property.value())
                    && is_a11y_relation_prop(&prop_key)
                    && expr_produces_string_literal(&expr)
                {
                    self.emit(
                        "invalid_a11y_relation_ref",
                        property.syntax(),
                        "accessibility relation properties expect a scoped &handle reference rather than a string literal",
                    );
                }
            }
        }
        if is_portal && !layout.component_has_open_dismiss {
            let open_arg = node
                .actuals()
                .iter()
                .flat_map(ast::Actuals::arguments)
                .find(|arg| key(arg.key()).as_deref() == Some("open"));
            let portal_open = directives(node)
                .filter(|d| d.builtin() == Some(BuiltinDirective::Portal))
                .find_map(|d| named_argument(&d, "open"));
            let readonly_dynamic_open = open_arg
                .as_ref()
                .and_then(|arg| {
                    let writable = arg.binding().is_some_and(|b| {
                        matches!(
                            b.mode(),
                            Some(ast::BindingMode::Write | ast::BindingMode::Forward)
                        )
                    });
                    if writable {
                        return None;
                    }
                    let expr = actual_value(arg)?;
                    let static_bool =
                        literal(&expr).is_some_and(|tok| matches!(tok.text(), "true" | "false"));
                    (!static_bool).then_some(arg.syntax().clone())
                })
                .or_else(|| {
                    let expr = portal_open?;
                    let static_bool =
                        literal(&expr).is_some_and(|tok| matches!(tok.text(), "true" | "false"));
                    (!static_bool).then_some(expr.syntax().clone())
                });
            if let Some(open_site) = readonly_dynamic_open
                && !is_true(actual(node, "delegate_dismiss"))
                && !is_true(actual(node, "delegate_close"))
                && !node.body().is_some_and(|body| {
                    has_overlay_dismiss_event(body.syntax())
                        || subtree_has_close_route(body.syntax())
                })
            {
                self.emit(
                    "overlay_dismiss_deadlock",
                    &open_site,
                    "portal binds read-only open without a dismiss handler or close action",
                );
            }
        }
        if let Some(ratio) = props.aspect_ratio()
            && !literal(&ratio.1).is_some_and(|value| value.text() == "null")
        {
            if definite.into_iter().all(|v| v) {
                let ratio_site = props
                    .aspect_ratio
                    .as_ref()
                    .map_or(site, |(_, value)| value.syntax());
                self.emit("aspect_ratio_overconstrained", ratio_site, "both axes already have definite sizes, so aspect_ratio cannot derive either axis");
            } else if positive_aspect_ratio(&ratio) {
                if definite[0] && sizes[1].kind == Sizing::Auto {
                    definite[1] = true;
                }
                if definite[1] && sizes[0].kind == Sizing::Auto {
                    definite[0] = true;
                }
            }
        }
        if let Some(parent) = parent {
            let spacer_collapse = tag == "spacer"
                && parent_main.is_some_and(|axis| {
                    sizes[axis as usize].empty_stretch()
                        && !parent.has_spread
                        && (parent.sizing[axis as usize].kind == Sizing::Fit
                            || (parent.sizing[axis as usize].kind == Sizing::Auto
                                && !parent.definite(axis)
                                && parent.has_grandparent))
                });
            if spacer_collapse
                || Axis::BOTH.into_iter().any(|axis| {
                    sizes[axis as usize].empty_stretch()
                        && parent.sizing[axis as usize].kind == Sizing::Fit
                        && !sibling_supports(source, node, parent.node, axis)
                })
            {
                self.emit("empty_stretch_in_fit", site, "a stretch child has no minimum or intrinsic sibling size inside this .fit parent");
            }
            if main_axis(parent.node) != Some(Axis::Inline)
                && is_true(actual(node, "truncate"))
                && inline_margin(source, node)
            {
                self.emit(
                    "truncate_with_inline_margin",
                    site,
                    "inline margin reduces the content width available for ellipsis truncation",
                );
            }
        }
        if tag == "scroll_view" {
            let scroll = actual(node, "axis").as_ref().and_then(dot);
            let unbounded = Axis::BOTH
                .into_iter()
                .filter(|axis| match scroll.as_deref() {
                    Some("both") => true,
                    Some("x") => *axis == Axis::Inline,
                    _ => *axis == Axis::Block,
                })
                .any(|axis| {
                    let size = sizes[axis as usize];
                    !definite[axis as usize]
                        && size.max.is_none()
                        && (size.kind == Sizing::Fit
                            || parent.is_some_and(|parent| {
                                parent.sizing[axis as usize].kind == Sizing::Fit
                                    && parent.sizing[axis as usize].max.is_none()
                            }))
                });
            if unbounded {
                self.emit(
                    "unbounded_scroll_viewport",
                    site,
                    "provide a finite bound on the viewport's scroll axis",
                );
            }
        }
        if let Some(split) = actual(node, "split_scope") {
            if layout.split || !split_bounds(source, split.clone()) {
                self.emit("split_scope_unbounded_lead", split.syntax(), "give the split scope explicit bounds and avoid nesting split scopes on the same layout spine");
            }
            layout.split = true;
        }
        layout.rtl = match actual(node, "direction").as_ref().and_then(dot).as_deref() {
            Some("rtl") => true,
            Some("ltr") => false,
            _ => layout.rtl,
        };
        if layout.rtl {
            for value in node.actuals().iter().flat_map(ast::Actuals::arguments) {
                if let (Some(key), Some(expr)) = (key(value.key()), actual_value(&value))
                    && physical_edge(&key, &expr)
                {
                    self.emit(
                        "physical_edge_in_rtl_project",
                        value.syntax(),
                        "use a logical start or end edge for this RTL layout",
                    );
                }
            }
            for item in node
                .items()
                .filter(|item| item.syntax().kind() == K::WhenBlock)
            {
                self.physical_properties(item.syntax());
            }
        }
        let role = node_role(source, node);
        if let Some(role) = &role
            && parent.is_some_and(|parent| node_role(source, parent.node).as_ref() == Some(role))
        {
            self.emit(
                "redundant_accessible_role",
                site,
                "this control repeats the interactive accessibility role of its wrapper",
            );
        }
        let hit = actual(node, "hit").as_ref().and_then(dot);
        if !matches!(hit.as_deref(), Some("none" | "passthrough"))
            && (role.is_some() || pointer_handler(node))
            && sizes.into_iter().any(Size::short_touch_target)
        {
            self.emit(
                "small_coarse_touch_target",
                site,
                "this interactive target is smaller than 44dp on at least one axis",
            );
        }
        let callee = component_call(source, node);
        let target = interaction(source, node, callee.is_some(), layout.location);
        let find_target = layout.context.interactive_ancestor && !target.target;
        let mut composition = Composition {
            slots: BTreeMap::new(),
            has_target: false,
            remaining: 8192,
        };
        let supplied = callee.as_ref().map(|_| fills(node));
        if let Some(((callee_source, callee), supplied)) = callee.as_ref().zip(supplied.as_deref())
            && (find_target || !supplied.is_empty())
        {
            let mut context = layout.context;
            context.interactive_ancestor |= target.owner;
            composition.inspect_component(
                *callee_source,
                callee,
                &FillScope {
                    source,
                    fills: supplied,
                    outer: None,
                    location: target.descendants,
                    caller_props: &caller_props,
                },
                CompositionFlow {
                    context,
                    location: ControlLocation {
                        part: target.forwarded.borrowed(),
                        ..Default::default()
                    },
                    caller_props: &props,
                    find_target,
                    depth: 0,
                },
            );
        }
        if layout.context.interactive_ancestor && (target.target || composition.has_target) {
            self.emit(
                "nested_interactive_control",
                site,
                "place independent interactive controls beside the ancestor action or focus owner",
            );
        }
        layout.location = target.descendants;
        layout.context.interactive_ancestor |= target.owner;
        if props.display().as_deref() != Some("contents") {
            let has_spread = node
                .actuals()
                .is_some_and(|actuals| actuals.spreads().next().is_some());
            layout.parent = Some(Parent {
                node,
                definite,
                sizing: sizes,
                cross_stretch: container_cross_stretch(node),
                has_spread,
                has_grandparent: parent.is_some(),
            });
        }
        if let Some(supplied) = supplied {
            for fill in supplied {
                let mut fill_layout = layout;
                let context = composition
                    .slots
                    .get(&fill.name)
                    .copied()
                    .unwrap_or_default();
                fill_layout.context = context.inherited;
                fill_layout.location = layout.location.with_slot_root(context.owns_root);
                for node in fill.nodes {
                    if let Some(node) = ast::Node::cast(node.clone()) {
                        self.node(&node, fill_layout);
                    } else {
                        let mut child_layout = fill_layout;
                        if virtual_loop(&node) {
                            child_layout.context.scroll_axes = [false; 2];
                        }
                        self.walk_layout(&node, child_layout);
                    }
                }
            }
        } else if let Some(body) = node.body() {
            layout.context = layout.context.inside_native(node, &props);
            self.walk_layout(body.syntax(), layout);
        }
    }

    fn physical_properties(&mut self, body: &SyntaxNode) {
        for property in body.descendants().filter_map(ast::Property::cast) {
            if let (Some(key), Some(value)) = (key(property.key()), property.value())
                && physical_edge(&key, &value)
            {
                self.emit(
                    "physical_edge_in_rtl_project",
                    property.syntax(),
                    "use a logical start or end edge for this RTL layout",
                );
            }
        }
    }
}

fn user_token(query: &ast::Query) -> bool {
    query
        .path()
        .and_then(|path| path.head().next())
        .is_some_and(|head| !matches!(head.text(), "view" | "env"))
}

fn uses_geometry_token(property: String, expr: Expr) -> bool {
    property != "color"
        && property_caps(&property, Some(&expr)) & (CAP_LAYOUT | CAP_TYPOGRAPHY) != 0
        && expr
            .syntax()
            .descendants()
            .filter_map(ast::Query::cast)
            .any(|query| user_token(&query))
}

fn static_value(source: Source<'_>, expr: &Expr) -> bool {
    expr.syntax().descendants().all(|node| match node.kind() {
        K::NameExpr => ast::child::<ast::Name>(&node).map(name).is_some_and(|n| {
            source.resolve(&n).is_some_and(|(_, definition)| {
                matches!(
                    definition.kind(),
                    K::ConstDecl | K::PureAlias | K::Theme | K::Tokens
                )
            }) || n.rsplit_once("::").is_some_and(|(owner, _)| {
                source
                    .resolve(owner)
                    .is_some_and(|(_, definition)| definition.kind() == K::Enum)
            })
        }),
        K::CallExpr => ast::child::<ast::Name>(&node)
            .map(name)
            .is_some_and(|name| {
                matches!(
                    name.as_str(),
                    "linear_rgba"
                        | "srgba"
                        | "oklch"
                        | "with_alpha"
                        | "mix_color"
                        | "ratio"
                        | "min"
                        | "max"
                        | "clamp"
                        | "abs"
                        | "lerp"
                        | "sin"
                        | "cos"
                        | "atan2"
                )
            }),
        K::Query | K::Ref => false,
        _ => true,
    })
}

fn static_stops(source: Source<'_>, expr: Expr) -> bool {
    if static_value(source, &expr) {
        return true;
    }
    let Some(Expr::List(list)) = ungroup(expr) else {
        return false;
    };
    list.items().all(|stop| {
        let ast::ListItem::Value(stop) = stop else {
            return false;
        };
        let Some(Expr::Tuple(tuple)) = ungroup(stop) else {
            return false;
        };
        let mut elements = tuple.elements();
        let Some(color) = elements.next() else {
            return false;
        };
        let direct_token =
            matches!(ungroup(color.clone()), Some(Expr::Token(query)) if user_token(&query));
        (direct_token || static_value(source, &color))
            && elements.all(|position| static_value(source, &position))
    })
}

fn dynamic_gradient(source: Source<'_>, call: &ast::CallExpr) -> bool {
    let Some(tag) = call.name().map(name) else {
        return false;
    };
    let stops_index = match tag.as_str() {
        "linear_gradient" => 1,
        "radial_gradient" | "conic_gradient" => 0,
        _ => return false,
    };
    if source.resolve(&tag).is_some() {
        return false;
    }
    call.arguments().enumerate().any(|(index, arg)| {
        let field = key(arg.key());
        arg.value().is_some_and(|value| {
            if field.as_deref() == Some("stops") || (field.is_none() && index == stops_index) {
                !static_stops(source, value)
            } else {
                !static_value(source, &value)
            }
        })
    })
}

fn dynamic_theme(source: Source<'_>, expression: &Expr) -> bool {
    expression.syntax().descendants().any(|node| {
        let condition = match node.kind() {
            K::TernaryExpr => ast::TernaryExpr::cast(node).and_then(|expr| expr.operands().next()),
            K::MatchExpr => ast::MatchExpr::cast(node).and_then(|expr| expr.scrutinee()),
            _ => None,
        };
        condition.is_some_and(|condition| !static_value(source, &condition))
    })
}

impl Lints<'_, '_> {
    fn animation(&mut self, directive: &ast::DirectiveAttachment) {
        if named_argument(directive, "phase")
            .as_ref()
            .and_then(dot)
            .as_deref()
            != Some("exit")
        {
            return;
        }
        let argument = |key| named_argument(directive, key);
        let duration = argument("duration").and_then(|expr| milliseconds(self.source, &expr));
        let delay = match argument("delay") {
            Some(expr) => milliseconds(self.source, &expr),
            None => Some(0.0),
        };
        let iterations = match argument("iterations") {
            Some(expr) if dot(&expr).as_deref() == Some("infinite") => Some(f64::INFINITY),
            Some(expr) => measure(self.source, &expr)
                .and_then(|(value, unit)| unit.is_empty().then_some(value)),
            None => Some(1.0),
        };
        if iterations == Some(f64::INFINITY)
            || duration
                .zip(delay)
                .zip(iterations)
                .is_some_and(|((duration, delay), iterations)| {
                    delay + duration * iterations > 500.0
                })
        {
            self.emit(
                "exit_snapshot_long_duration",
                directive.syntax(),
                "this exit animation retains the detached snapshot for more than 500ms",
            );
        }
    }

    fn theme(&mut self, node: &ast::Node, directive: &ast::DirectiveAttachment) {
        let Some(expression) = named_argument(directive, "apply") else {
            return;
        };
        if !dynamic_theme(self.source, &expression) {
            return;
        }
        let repeated_scope = self.in_repeated_scope(node.syntax());
        if node.syntax().descendants().any(|node| {
            if !repeated_scope && !self.in_repeated_scope(&node) {
                return false;
            }
            match node.kind() {
                K::Actual => ast::Actual::cast(node).is_some_and(|arg| {
                    key(arg.key())
                        .zip(actual_value(&arg))
                        .is_some_and(|(key, expr)| uses_geometry_token(key, expr))
                }),
                K::Property => ast::Property::cast(node).is_some_and(|property| {
                    key(property.key())
                        .zip(property.value())
                        .is_some_and(|(key, expr)| uses_geometry_token(key, expr))
                }),
                K::CallExpr => ast::CallExpr::cast(node).is_some_and(|call| {
                    call.name().map(name).as_deref() == Some("span")
                        && call.arguments().any(|arg| {
                            key(arg.key())
                                .zip(arg.value())
                                .is_some_and(|(key, expr)| uses_geometry_token(key, expr))
                        })
                }),
                _ => false,
            }
        }) {
            self.emit(
                "theme_geom_invalidation_hotspot",
                directive.syntax(),
                "a dynamic theme switch reaches geometry tokens in repeated content",
            );
        }
    }

    fn choreography(&mut self, track: &ast::Track) {
        let mut duration = None;
        let mut exit = false;
        for field in track.fields() {
            match field.key().as_ref().map(|token| token.text()) {
                Some("duration") => {
                    duration = field
                        .value()
                        .and_then(|value| milliseconds(self.source, &value))
                }
                Some("phase") => {
                    exit = field.value().as_ref().and_then(dot).as_deref() == Some("exit")
                }
                _ => {}
            }
        }
        let offset = match track.offset().and_then(|offset| offset.value()) {
            Some(value) => milliseconds(self.source, &value),
            None => Some(0.0),
        };
        if exit
            && duration
                .zip(offset)
                .is_some_and(|(duration, offset)| duration + offset > 500.0)
        {
            self.emit(
                "exit_snapshot_long_duration",
                track.syntax(),
                "this exit track retains the detached snapshot for more than 500ms",
            );
        }
    }
}

pub(super) fn check_source_lints(
    program: &LinkedProgram,
    repeated: &BTreeMap<usize, Vec<(u32, u32)>>,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) {
    for &module in program.emission_modules() {
        let Some(linked) = program.modules.get(module) else {
            continue;
        };
        let Some(package) = program.packages.get(linked.package) else {
            continue;
        };
        let rtl = rtl_package(&package.manifest);
        let mut lints = Lints {
            source: Source { program, module },
            manifest: &package.manifest,
            path: &linked.path,
            repeated: merged_ranges(repeated.get(&module).cloned().unwrap_or_default()),
            diagnostics,
        };
        for item in linked.ast.items() {
            if let Some(component) = ast::Component::cast(item.syntax().clone()) {
                let mut component_has_open_dismiss = component.parameters().is_some_and(|params| {
                    params.parameters().any(|param| {
                        matches!(
                            param.mode(),
                            ast::ParamMode::Inout | ast::ParamMode::RequiredInout
                        ) && param.name().map(name).as_deref() == Some("open")
                    })
                });
                if let Some(wraps) = component.wraps()
                    && let Some(controller_name) = wraps.controller().map(name)
                {
                    let bare = controller_name
                        .strip_prefix("headless::")
                        .unwrap_or(&controller_name);
                    if matches!(bare, "Tooltip" | "tooltip" | "HoverCard" | "hover_card") {
                        component_has_open_dismiss = true;
                    }
                }
                if let Some(RootController::Native(controller)) =
                    RootController::declared(&component)
                {
                    for item in component.items() {
                        if let Some(out) = ast::Out::cast(item.syntax().clone())
                            && let Some(out_name) = out.name().map(name)
                            && ((controller.property(&out_name).is_some()
                                && controller.output_type(&out_name).is_none())
                                || controller_stale_config_alias(controller, &out_name).is_some())
                        {
                            lints.emit(
                                "misplaced_controller_config",
                                out.syntax(),
                                "pass controller configuration properties on the wrapped root node instead of declaring an out port",
                            );
                        }
                    }
                    if controller == Controller::SplitPane
                        && let Some(body) = component.body()
                        && let Some(bad_root) = split_pane_root_violation(body.syntax())
                    {
                        lints.emit(
                            "incompatible_controller_topology",
                            &bad_root,
                            "SplitPane requires a non-wrapping linear root layout (row, col, or flow(wrap: false))",
                        );
                    }
                    if controller == Controller::Overlay
                        && let Some(body) = component.body()
                    {
                        for part in ["close", "trigger"] {
                            let (count, dup) = count_exclusive_parts(body.syntax(), part);
                            if count >= 2
                                && let Some(site) = dup
                            {
                                lints.emit(
                                    "overlay_dismiss_deadlock",
                                    &site,
                                    "overlay component declares multiple simultaneous exclusive trigger/close parts",
                                );
                            }
                        }
                    }
                }
                if let Some(body) = component.body() {
                    if has_overlay_dismiss_event(body.syntax()) {
                        component_has_open_dismiss = true;
                    }
                    lints.walk_layout(
                        body.syntax(),
                        Layout {
                            parent: None,
                            context: ChildContext::default(),
                            location: ControlLocation {
                                wrapped_root: native_controller(&component),
                                ..Default::default()
                            },
                            rtl,
                            split: false,
                            component_has_open_dismiss,
                        },
                    );
                }
            } else if rtl && matches!(item.syntax().kind(), K::Skin | K::ModOverride) {
                lints.physical_properties(item.syntax());
            }
            for node in item.syntax().descendants() {
                match node.kind() {
                    K::Node => {
                        if let Some(node) = ast::Node::cast(node) {
                            for directive in directives(&node)
                                .filter(|d| d.builtin() == Some(BuiltinDirective::Theme))
                            {
                                lints.theme(&node, &directive);
                            }
                        }
                    }
                    K::DirectiveAttachment => {
                        if let Some(directive) = ast::DirectiveAttachment::cast(node)
                            && directive.builtin() == Some(BuiltinDirective::Animation)
                        {
                            lints.animation(&directive);
                        }
                    }
                    K::Track => {
                        if let Some(track) = ast::Track::cast(node) {
                            lints.choreography(&track);
                        }
                    }
                    K::CallExpr if lints.in_repeated_scope(&node) => {
                        if let Some(call) = ast::CallExpr::cast(node)
                            && dynamic_gradient(lints.source, &call)
                        {
                            lints.emit("hot_list_dynamic_gradient", call.syntax(), "this repeated gradient requires a dynamic gradient slot per live item");
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
