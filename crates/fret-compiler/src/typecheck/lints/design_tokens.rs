use super::{
    AstNode, Expr, K, Lints, Source, SyntaxNode, actual_value, ast, key, literal, measure, name,
    ungroup,
};

const COLOR: &str = "no_raw_color";
const FONT: &str = "no_raw_font_size";
const RADIUS: &str = "no_raw_radius";

fn channels(expr: &Expr) -> Option<ast::CallExpr> {
    let Expr::Call(call) = ungroup(expr.clone())? else {
        return None;
    };
    matches!(
        call.name().map(name).as_deref(),
        Some("rgba" | "linear_rgba" | "srgba" | "oklch")
    )
    .then_some(call)
}

pub(super) fn transparent(source: Source<'_>, expr: &Expr) -> bool {
    if let Some(color) = literal(expr).filter(|token| token.kind() == K::Color) {
        let hex = color.text();
        return hex.len() == 5 && hex.ends_with('0') || hex.len() == 9 && hex.ends_with("00");
    }
    channels(expr)
        .and_then(|call| call.arguments().nth(3)?.value())
        .and_then(|alpha| measure(source, &alpha))
        .is_some_and(|(alpha, _)| alpha == 0.0)
}

fn raw_color(source: Source<'_>, expr: &Expr) -> bool {
    let raw = literal(expr).is_some_and(|token| token.kind() == K::Color)
        || channels(expr).is_some_and(|call| {
            call.arguments().all(|arg| {
                arg.value()
                    .and_then(|channel| literal(&channel))
                    .is_some_and(|token| token.kind() == K::NumCandidate)
            })
        });
    raw && !transparent(source, expr)
}

impl Lints<'_, '_> {
    pub(super) fn design_tokens_enabled(&self) -> bool {
        [COLOR, FONT, RADIUS]
            .into_iter()
            .any(|rule| self.enabled(rule))
    }

    pub(super) fn design_tokens(&mut self, site: &SyntaxNode) {
        let (property, value) = if let Some(prop) = ast::Property::cast(site.clone()) {
            (key(prop.key()), prop.value())
        } else if let Some(arg) = ast::Actual::cast(site.clone()) {
            (key(arg.key()), actual_value(&arg))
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
        let Some(property) = property else { return };
        let (rule, help) = match property.as_str() {
            "font_size" => (FONT, "use a typography token for font_size"),
            key if key == "radius" || key.starts_with("radius_") => {
                (RADIUS, "use a radius token or zero for corner geometry")
            }
            _ => return,
        };
        if self.enabled(rule)
            && expressions().any(|expr| {
                matches!(expr, Expr::Literal(_))
                    && measure(self.source, &expr).is_some_and(|(number, unit)| {
                        matches!(unit, "dp" | "px" | "rem" | "vw" | "vh" | "vmin" | "vmax")
                            && (rule == FONT || number != 0.0)
                    })
            })
        {
            self.emit(rule, site, help);
        }
    }
}
