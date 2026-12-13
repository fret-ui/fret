//! Source-level size classification and resting layout properties.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{AstNode, Expr, Source, actual, actual_value, ast, dot, key, measure, name, ungroup};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Axis {
    Inline,
    Block,
}

impl Axis {
    pub(super) const BOTH: [Self; 2] = [Self::Inline, Self::Block];

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Inline => "w",
            Self::Block => "h",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sizing {
    Auto,
    Fit,
    FlexFit,
    Stretch,
    Fixed,
    Relative,
    Unknown,
}

#[derive(Clone, Copy)]
pub(super) struct Size {
    pub(super) kind: Sizing,
    pub(super) min: Option<(f64, &'static str)>,
    pub(super) max: Option<(f64, &'static str)>,
    zero_min: bool,
    empty_stretch: bool,
}

impl Size {
    fn plain(kind: Sizing) -> Self {
        Self {
            kind,
            min: None,
            max: None,
            zero_min: true,
            empty_stretch: kind == Sizing::Stretch,
        }
    }

    pub(super) fn empty_stretch(self) -> bool {
        self.empty_stretch
    }

    pub(super) fn shrinkable(self) -> bool {
        matches!(self.kind, Sizing::Auto | Sizing::Stretch | Sizing::FlexFit) && self.zero_min
    }

    pub(super) fn definite(self) -> bool {
        matches!(
            self.kind,
            Sizing::Fixed | Sizing::Relative | Sizing::Stretch
        )
    }

    pub(super) fn short_touch_target(self) -> bool {
        self.max.is_some_and(|(max, unit)| {
            unit == "dp"
                && max < 44.0
                && self
                    .min
                    .is_none_or(|(min, unit)| (unit == "dp" || min == 0.0) && min < 44.0)
        })
    }
}

pub(super) fn classify(source: Source<'_>, expression: Expr) -> Size {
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
    if let Expr::Ternary(conditional) = expression {
        return Size {
            empty_stretch: conditional
                .operands()
                .skip(1)
                .any(|branch| classify(source, branch).empty_stretch()),
            ..Size::plain(Sizing::Unknown)
        };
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
                        empty_stretch: preferred.empty_stretch()
                            && min.is_none_or(|(min, _)| min <= 0.0),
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

pub(super) type SourcedValue<'a> = (Source<'a>, Expr);

pub(super) enum SkinValue<'a> {
    Value(SourcedValue<'a>),
    Unknown,
}

pub(super) fn skin_expr_value<'a>(
    source: Source<'a>,
    value: Expr,
    properties: &[&str],
) -> Option<SkinValue<'a>> {
    let mut result = None;
    super::skins::visit(source, value, |source, item| {
        if let Some(item) = item {
            if let Some(property) = ast::Property::cast(item)
                && key(property.key()).is_some_and(|key| properties.contains(&key.as_str()))
                && let Some(value) = property.value()
            {
                result = Some(SkinValue::Value((source, value)));
            }
        } else {
            result = Some(SkinValue::Unknown);
        }
    });
    result
}

// Inline direction, alignment, and paint each win over their resting skin slot.
pub(super) fn resting_property<'a>(
    source: Source<'a>,
    node: &ast::Node,
    properties: &[&str],
) -> Option<SkinValue<'a>> {
    let body = node
        .items()
        .filter_map(|item| {
            let property = ast::Property::cast(item.syntax().clone())?;
            properties
                .contains(&key(property.key())?.as_str())
                .then(|| property.value())?
        })
        .last();
    let inline = || {
        node.actuals()
            .iter()
            .flat_map(ast::Actuals::arguments)
            .filter_map(|arg| {
                properties
                    .contains(&key(arg.key())?.as_str())
                    .then(|| actual_value(&arg))?
            })
            .last()
    };
    body.or_else(inline)
        .map(|value| SkinValue::Value((source, value)))
        .or_else(|| skin_expr_value(source, actual(node, "skin")?, properties))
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
pub(super) struct LayoutProps<'a> {
    axes: [Option<SourcedValue<'a>>; 2],
    skin: Option<SourcedValue<'a>>,
    anchor: Option<SourcedValue<'a>>,
    pub(super) aspect_ratio: Option<SourcedValue<'a>>,
    display: Option<SourcedValue<'a>>,
}

impl<'a> LayoutProps<'a> {
    pub(super) fn resolve(source: Source<'a>, node: &ast::Node, caller: &Self) -> Self {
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

    pub(super) fn size(&self, axis: Axis) -> Size {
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
        skin_expr_value(*source, value.clone(), properties)
    }

    pub(super) fn aspect_ratio(&self) -> Option<SourcedValue<'a>> {
        self.aspect_ratio
            .clone()
            .or_else(|| match self.skin_value(&["aspect_ratio"])? {
                SkinValue::Value(ratio) => Some(ratio),
                SkinValue::Unknown => None,
            })
    }

    pub(super) fn display(&self) -> Option<String> {
        self.display.as_ref().and_then(|(_, value)| dot(value))
    }
}

pub(super) fn positive_aspect_ratio((source, value): &SourcedValue<'_>) -> bool {
    measure(*source, value)
        .is_some_and(|(value, unit)| unit.is_empty() && value.is_finite() && value > 0.0)
}

pub(super) fn node_size(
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

pub(super) fn main_axis(node: &ast::Node) -> Option<Axis> {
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
