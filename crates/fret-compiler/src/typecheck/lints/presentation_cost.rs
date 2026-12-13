//! Source lints for visual allocation and snapshot lifetimes.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{
    AstNode, CAP_LAYOUT, CAP_TYPOGRAPHY, Expr, K, Lints, Source, actual_value, ast, dot, key,
    measure, milliseconds, name, named_argument, property_caps, ungroup,
};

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

pub(super) fn dynamic_gradient(source: Source<'_>, call: &ast::CallExpr) -> bool {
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
    pub(super) fn animation(&mut self, directive: &ast::DirectiveAttachment) {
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

    pub(super) fn theme(&mut self, node: &ast::Node, directive: &ast::DirectiveAttachment) {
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

    pub(super) fn choreography(&mut self, track: &ast::Track) {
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
