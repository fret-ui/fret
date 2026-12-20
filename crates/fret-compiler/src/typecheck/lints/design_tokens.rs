use std::collections::BTreeSet;

use super::{
    AstNode, Expr, K, Lints, Source, SyntaxNode, actual_value, ast, component_call, key, literal,
    measure, name, property_caps, ungroup,
};

const COLOR: &str = "no_raw_color";
const FONT: &str = "no_raw_font_size";
const RADIUS: &str = "no_raw_radius";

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

fn is_component_business_param(source: Source<'_>, actual: &ast::Actual, prop_name: &str) -> bool {
    let Some(call_node) = actual
        .syntax()
        .parent()
        .and_then(|actuals| actuals.parent())
        .cloned()
        .and_then(ast::Node::cast)
    else {
        return false;
    };
    let Some((_, callee)) = component_call(source, &call_node) else {
        return false;
    };
    callee.parameters().is_some_and(|params| {
        params
            .parameters()
            .any(|param| param.name().map(name).as_deref() == Some(prop_name))
    })
}

#[derive(Default)]
struct ParamStyleFlow {
    any_style: bool,
    font_size: bool,
    radius: bool,
}

fn expr_references_any(expr: &Expr, tracked: &BTreeSet<String>) -> bool {
    expr.syntax()
        .descendants()
        .filter_map(ast::NameExpr::cast)
        .filter_map(|id| id.name().map(name))
        .any(|ident| !ident.contains("::") && tracked.contains(&ident))
}

fn param_style_flow(source: Source<'_>, body: &SyntaxNode, param_name: &str) -> ParamStyleFlow {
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
            if property_caps(&prop_name, Some(&value)) != 0 {
                flow.any_style = true;
            }
            if prop_name == "font_size" {
                flow.font_size = true;
            } else if prop_name == "radius" || prop_name.starts_with("radius_") {
                flow.radius = true;
            }
        } else if let Some(actual) = ast::Actual::cast(node.clone())
            && let (Some(prop_name), Some(value)) = (key(actual.key()), actual_value(&actual))
            && expr_references_any(&value, &tracked)
            && !is_component_business_param(source, &actual, &prop_name)
        {
            if property_caps(&prop_name, Some(&value)) != 0 || prop_name == "skin" {
                flow.any_style = true;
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
        if let Some(param) = ast::Param::cast(site.clone()) {
            let (Some(param_name), Some(default_value)) =
                (param.name().map(name), param.default_value())
            else {
                return;
            };
            let Some(body) = std::iter::successors(site.parent(), |p| p.parent())
                .cloned()
                .find_map(ast::Component::cast)
                .and_then(|component| component.body())
            else {
                return;
            };
            self.check_param_default(site, &param_name, &default_value, body.syntax());
            return;
        }
        if let Some(param) = ast::SkinParam::cast(site.clone()) {
            let (Some(param_name), Some(default_value)) =
                (param.name().map(name), param.default_value())
            else {
                return;
            };
            let Some(body) = std::iter::successors(site.parent(), |p| p.parent())
                .cloned()
                .find_map(ast::Skin::cast)
                .and_then(|skin| skin.body())
            else {
                return;
            };
            self.check_param_default(site, &param_name, &default_value, body.syntax());
            return;
        }

        let (property, value, is_business_param) =
            if let Some(prop) = ast::Property::cast(site.clone()) {
                (key(prop.key()), prop.value(), false)
            } else if let Some(arg) = ast::Actual::cast(site.clone()) {
                let property = key(arg.key());
                let business = property
                    .as_deref()
                    .is_some_and(|prop| is_component_business_param(self.source, &arg, prop));
                (property, actual_value(&arg), business)
            } else {
                return;
            };
        let Some(value) = value else { return };
        let expressions = || value.syntax().descendants().filter_map(Expr::cast);
        if self.enabled(COLOR) && expressions().any(|expr| raw_color(self.source, &expr)) {
            self.emit(
                COLOR,
                site,
                "use a color token for component and skin paint",
            );
        }
        if is_business_param {
            return;
        }
        let Some(property) = property else { return };
        let (rule, help) = match property.as_str() {
            "font_size" => (FONT, "use a typography token for font_size"),
            key if key == "radius" || key.starts_with("radius_") => {
                (RADIUS, "use a radius token or zero for corner geometry")
            }
            _ => return,
        };
        if self.enabled(rule) && has_raw_length(self.source, &value, rule == RADIUS) {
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
        let flow = param_style_flow(self.source, body, param_name);
        if self.enabled(COLOR)
            && flow.any_style
            && default_value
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
        if self.enabled(FONT) && flow.font_size && has_raw_length(self.source, default_value, false)
        {
            self.emit(FONT, site, "use a typography token for font_size");
        }
        if self.enabled(RADIUS) && flow.radius && has_raw_length(self.source, default_value, true) {
            self.emit(
                RADIUS,
                site,
                "use a radius token or zero for corner geometry",
            );
        }
    }
}
