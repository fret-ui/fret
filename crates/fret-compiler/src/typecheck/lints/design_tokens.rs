use std::collections::BTreeSet;

use super::{
    AstNode, CAP_PAINT, CAP_TYPOGRAPHY, Expr, K, Lints, Source, SyntaxNode, actual_value, ast,
    component_call, key, literal, measure, name, property_caps, ungroup,
};

const COLOR: &str = "no_raw_color";
const FONT: &str = "no_raw_font_size";
const RADIUS: &str = "no_raw_radius";
const MAX_FLOW_DEPTH: usize = 8;

fn channels(source: Source<'_>, expr: &Expr) -> Option<ast::CallExpr> {
    let Expr::Call(call) = ungroup(expr.clone())? else {
        return None;
    };
    let target = call.name().map(name)?;
    if !matches!(target.as_str(), "linear_rgba" | "srgba" | "oklch") {
        return None;
    }
    if source.resolve(&target).is_some() {
        return None;
    }
    Some(call)
}

fn numeric_channel_literal(expr: &Expr) -> bool {
    match ungroup(expr.clone()) {
        Some(Expr::Literal(value)) => value
            .value()
            .is_some_and(|token| token.kind() == K::NumCandidate),
        Some(Expr::Prefix(prefix))
            if prefix
                .operator()
                .is_some_and(|op| matches!(op.kind(), K::Minus | K::Plus)) =>
        {
            prefix
                .operand()
                .is_some_and(|inner| numeric_channel_literal(&inner))
        }
        _ => false,
    }
}

pub(super) fn transparent(source: Source<'_>, expr: &Expr) -> bool {
    if let Some(color) = literal(expr).filter(|token| token.kind() == K::Color) {
        let hex = color.text();
        return hex.len() == 5 && hex.ends_with('0') || hex.len() == 9 && hex.ends_with("00");
    }
    channels(source, expr)
        .and_then(|call| call.arguments().nth(3)?.value())
        .and_then(|alpha| measure(source, &alpha))
        .is_some_and(|(alpha, _)| alpha == 0.0)
}

fn raw_color(source: Source<'_>, expr: &Expr) -> bool {
    let raw = literal(expr).is_some_and(|token| token.kind() == K::Color)
        || channels(source, expr).is_some_and(|call| {
            let mut args = call.arguments().peekable();
            args.peek().is_some()
                && args.all(|arg| {
                    arg.value()
                        .is_some_and(|channel| numeric_channel_literal(&channel))
                })
        });
    raw && !transparent(source, expr)
}

fn has_raw_length(source: Source<'_>, value: &Expr, allow_zero: bool) -> bool {
    value
        .syntax()
        .descendants()
        .filter_map(Expr::cast)
        .any(|expr| {
            matches!(expr, Expr::Literal(_))
                && measure(source, &expr).is_some_and(|(number, unit)| {
                    matches!(unit, "dp" | "px" | "rem" | "vw" | "vh" | "vmin" | "vmax")
                        && (!allow_zero || number != 0.0)
                })
        })
}

fn resolve_component_param<'a>(
    source: Source<'a>,
    actual: &ast::Actual,
    prop_name: &str,
) -> Option<(Source<'a>, ast::Component)> {
    let call_node = actual
        .syntax()
        .parent()
        .and_then(|actuals| actuals.parent())
        .cloned()
        .and_then(ast::Node::cast)?;
    let (callee_source, callee) = component_call(source, &call_node)?;
    let declared = callee.parameters().is_some_and(|params| {
        params
            .parameters()
            .any(|param| param.name().map(name).as_deref() == Some(prop_name))
    });
    declared.then_some((callee_source, callee))
}

fn is_color_type_expr(ty: &ast::TypeExpr) -> bool {
    ty.name()
        .map(name)
        .is_some_and(|ident| ident.rsplit("::").next() == Some("Color"))
}

fn is_paint_type_expr(ty: &ast::TypeExpr) -> bool {
    ty.name().map(name).is_some_and(|ident| {
        matches!(
            ident.rsplit("::").next(),
            Some("Color" | "Border" | "BoxShadow" | "TextShadow" | "Outline" | "Gradient")
        )
    })
}

fn is_paint_typed_param(callee: &ast::Component, prop_name: &str) -> bool {
    let Some(params) = callee.parameters() else {
        return false;
    };
    params
        .parameters()
        .find(|param| param.name().map(name).as_deref() == Some(prop_name))
        .and_then(|param| param.type_expr())
        .is_some_and(|ty| is_paint_type_expr(&ty))
}

// A component that wraps a color picker or emits Color-valued editing events carries
// a data-bearing color value (such as `WorkbenchColorPicker(color: #6dc9e0)`) rather
// than a styling paint override.
fn is_color_value_picker_param(callee: &ast::Component, prop_name: &str) -> bool {
    if !matches!(
        prop_name,
        "color" | "value" | "swatch" | "default_color" | "initial_color"
    ) {
        return false;
    }
    if callee
        .wraps()
        .and_then(|w| w.controller())
        .map(name)
        .is_some_and(|ctrl| ctrl.rsplit("::").next() == Some("ColorPicker"))
    {
        return true;
    }
    callee
        .items()
        .filter_map(|item| ast::Event::cast(item.syntax().clone()))
        .filter_map(|event| event.payload())
        .any(|payload| {
            payload
                .positional()
                .is_some_and(|ty| is_color_type_expr(&ty))
                || payload
                    .fields()
                    .filter_map(|field| field.type_expr())
                    .any(|ty| is_color_type_expr(&ty))
        })
}

#[derive(Default)]
struct ParamStyleFlow {
    any_style: bool,
    paint: bool,
    font_size: bool,
    radius: bool,
}

impl ParamStyleFlow {
    fn merge(&mut self, other: Self) {
        self.any_style |= other.any_style;
        self.paint |= other.paint;
        self.font_size |= other.font_size;
        self.radius |= other.radius;
    }
}

fn expr_references_any(expr: &Expr, tracked: &BTreeSet<String>) -> bool {
    expr.syntax()
        .descendants()
        .filter_map(ast::NameExpr::cast)
        .filter_map(|id| id.name().map(name))
        .any(|ident| !ident.contains("::") && tracked.contains(&ident))
}

fn param_style_flow(source: Source<'_>, body: &SyntaxNode, param_name: &str) -> ParamStyleFlow {
    param_style_flow_inner(source, body, param_name, 0)
}

fn param_style_flow_inner(
    source: Source<'_>,
    body: &SyntaxNode,
    param_name: &str,
    depth: usize,
) -> ParamStyleFlow {
    let mut tracked = BTreeSet::from([param_name.to_owned()]);
    for node in body.descendants() {
        if let Some(local) = ast::Let::cast(node.clone())
            && let Some(expr) = local.expression()
            && expr_references_any(&expr, &tracked)
            && let Some(binder) = local.pattern().and_then(|p| p.binder())
            && let Some(ident) = binder.identifier()
        {
            tracked.insert(ident.text().to_owned());
        } else if matches!(node.kind(), K::Computed | K::State)
            && let Some(expr) = ast::child::<Expr>(&node)
            && expr_references_any(&expr, &tracked)
            && let Some(ident) = ast::child::<ast::Name>(&node).map(name)
        {
            tracked.insert(ident);
        }
    }

    let mut flow = ParamStyleFlow::default();
    for node in body.descendants() {
        if let Some(prop) = ast::Property::cast(node.clone())
            && let (Some(prop_name), Some(value)) = (key(prop.key()), prop.value())
            && expr_references_any(&value, &tracked)
        {
            let caps = property_caps(&prop_name, Some(&value));
            if caps != 0 {
                flow.any_style = true;
            }
            if caps & (CAP_PAINT | CAP_TYPOGRAPHY) != 0 {
                flow.paint = true;
            }
            if prop_name == "font_size" {
                flow.font_size = true;
            } else if prop_name == "radius" || prop_name.starts_with("radius_") {
                flow.radius = true;
            }
        } else if let Some(actual) = ast::Actual::cast(node.clone())
            && let (Some(prop_name), Some(value)) = (key(actual.key()), actual_value(&actual))
            && expr_references_any(&value, &tracked)
        {
            if let Some((callee_source, callee)) =
                resolve_component_param(source, &actual, &prop_name)
            {
                if depth < MAX_FLOW_DEPTH
                    && !is_color_value_picker_param(&callee, &prop_name)
                    && let Some(callee_body) = callee.body()
                {
                    flow.merge(param_style_flow_inner(
                        callee_source,
                        callee_body.syntax(),
                        &prop_name,
                        depth + 1,
                    ));
                }
                continue;
            }
            let caps = property_caps(&prop_name, Some(&value));
            if caps != 0 || prop_name == "skin" {
                flow.any_style = true;
            }
            if caps & (CAP_PAINT | CAP_TYPOGRAPHY) != 0 || prop_name == "skin" {
                flow.paint = true;
            }
            if prop_name == "font_size" {
                flow.font_size = true;
            } else if prop_name == "radius" || prop_name.starts_with("radius_") {
                flow.radius = true;
            }
        } else if let Some(spread) = ast::SkinSpread::cast(node)
            && spread
                .arguments()
                .filter_map(|arg| arg.value())
                .any(|value| expr_references_any(&value, &tracked))
        {
            flow.any_style = true;
            flow.paint = true;
        }
    }
    flow
}

impl Lints<'_, '_> {
    pub(super) fn design_tokens_enabled(&self) -> bool {
        [COLOR, FONT, RADIUS]
            .into_iter()
            .any(|rule| self.enabled(rule))
    }

    pub(super) fn design_tokens(&mut self, site: &SyntaxNode) {
        match site.kind() {
            K::Param => {
                if let Some(param) = ast::Param::cast(site.clone())
                    && let (Some(param_name), Some(default_value)) =
                        (param.name().map(name), param.default_value())
                    && let Some(body) = std::iter::successors(site.parent(), |p| p.parent())
                        .cloned()
                        .find_map(ast::Component::cast)
                        .and_then(|component| component.body())
                {
                    self.check_param_default(site, &param_name, &default_value, body.syntax());
                }
            }
            K::SkinParam => {
                if let Some(param) = ast::SkinParam::cast(site.clone())
                    && let (Some(param_name), Some(default_value)) =
                        (param.name().map(name), param.default_value())
                    && let Some(body) = std::iter::successors(site.parent(), |p| p.parent())
                        .cloned()
                        .find_map(ast::Skin::cast)
                        .and_then(|skin| skin.body())
                {
                    self.check_param_default(site, &param_name, &default_value, body.syntax());
                }
            }
            K::Property => {
                let Some(prop) = ast::Property::cast(site.clone()) else {
                    return;
                };
                let (property, Some(value)) = (key(prop.key()), prop.value()) else {
                    return;
                };
                if self.enabled(COLOR)
                    && value
                        .syntax()
                        .descendants()
                        .filter_map(Expr::cast)
                        .any(|expr| raw_color(self.source, &expr))
                {
                    self.emit(
                        COLOR,
                        site,
                        "use a color token for component and skin paint",
                    );
                }
                self.check_raw_length_property(site, property.as_deref(), &value);
            }
            K::Actual => {
                let Some(arg) = ast::Actual::cast(site.clone()) else {
                    return;
                };
                let Some(value) = actual_value(&arg) else {
                    return;
                };
                let property = key(arg.key());
                let has_color = self.enabled(COLOR)
                    && value
                        .syntax()
                        .descendants()
                        .filter_map(Expr::cast)
                        .any(|expr| raw_color(self.source, &expr));
                let length_rule = property.as_deref().and_then(length_rule_for_property);
                let has_length = length_rule.is_some_and(|(rule, _)| {
                    self.enabled(rule) && has_raw_length(self.source, &value, rule == RADIUS)
                });
                // Fast exit: >99% of actual arguments contain neither a raw color nor a raw
                // font_size/radius length, so we never need to resolve callees or walk bodies.
                if !has_color && !has_length {
                    return;
                }
                let component_param = property
                    .as_deref()
                    .and_then(|prop| resolve_component_param(self.source, &arg, prop));
                if has_color {
                    let color_flows_to_paint = match &component_param {
                        None => true,
                        Some((callee_source, callee)) => {
                            let prop = property.as_deref().unwrap_or_default();
                            is_paint_typed_param(callee, prop)
                                && !is_color_value_picker_param(callee, prop)
                                && callee.body().is_some_and(|body| {
                                    param_style_flow(*callee_source, body.syntax(), prop).paint
                                })
                        }
                    };
                    if color_flows_to_paint {
                        self.emit(
                            COLOR,
                            site,
                            "use a color token for component and skin paint",
                        );
                    }
                }
                if component_param.is_none()
                    && has_length
                    && let Some((rule, help)) = length_rule
                {
                    self.emit(rule, site, help);
                }
            }
            _ => {}
        }
    }

    fn check_raw_length_property(
        &mut self,
        site: &SyntaxNode,
        property: Option<&str>,
        value: &Expr,
    ) {
        let Some((rule, help)) = property.and_then(length_rule_for_property) else {
            return;
        };
        if self.enabled(rule) && has_raw_length(self.source, value, rule == RADIUS) {
            self.emit(rule, site, help);
        }
    }

    fn check_param_default(
        &mut self,
        site: &SyntaxNode,
        param_name: &str,
        default_value: &Expr,
        body: &SyntaxNode,
    ) {
        let has_color = self.enabled(COLOR)
            && default_value
                .syntax()
                .descendants()
                .filter_map(Expr::cast)
                .any(|expr| raw_color(self.source, &expr));
        let has_font = self.enabled(FONT) && has_raw_length(self.source, default_value, false);
        let has_radius = self.enabled(RADIUS) && has_raw_length(self.source, default_value, true);
        // Fast exit: avoid walking the component/skin body unless the default literal itself
        // actually carries a raw color or raw length.
        if !has_color && !has_font && !has_radius {
            return;
        }
        let flow = param_style_flow(self.source, body, param_name);
        if has_color && flow.paint {
            self.emit(
                COLOR,
                site,
                "use a color token for component and skin paint",
            );
        }
        if has_font && flow.font_size {
            self.emit(FONT, site, "use a typography token for font_size");
        }
        if has_radius && flow.radius {
            self.emit(
                RADIUS,
                site,
                "use a radius token or zero for corner geometry",
            );
        }
    }
}

fn length_rule_for_property(property: &str) -> Option<(&'static str, &'static str)> {
    match property {
        "font_size" => Some((FONT, "use a typography token for font_size")),
        key if key == "radius" || key.starts_with("radius_") => {
            Some((RADIUS, "use a radius token or zero for corner geometry"))
        }
        _ => None,
    }
}
