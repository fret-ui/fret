//! Walk statically applied skin layers in override order.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{AstNode, Expr, Source, SyntaxNode, ast, name, ungroup};

pub(super) fn visit<'a>(
    source: Source<'a>,
    expression: Expr,
    mut item: impl FnMut(Source<'a>, Option<SyntaxNode>),
) {
    visit_expr(source, expression, &mut 1024, &mut item);
}

fn visit_expr<'a>(
    source: Source<'a>,
    expression: Expr,
    budget: &mut usize,
    item: &mut impl FnMut(Source<'a>, Option<SyntaxNode>),
) {
    match ungroup(expression) {
        Some(Expr::Name(value)) => {
            if let Some(skin) = value.name() {
                visit_skin(source, &name(skin), budget, item);
            }
        }
        Some(Expr::Call(value)) => {
            if let Some(skin) = value.name() {
                visit_skin(source, &name(skin), budget, item);
            }
        }
        Some(Expr::List(list)) => {
            for entry in list.items() {
                match entry {
                    ast::ListItem::Value(value) => visit_expr(source, value, budget, item),
                    ast::ListItem::Spread(_) => item(source, None),
                }
            }
        }
        Some(Expr::Literal(value)) if value.value().is_some_and(|token| token.text() == "null") => {
        }
        _ => item(source, None),
    }
}

fn visit_skin<'a>(
    source: Source<'a>,
    skin: &str,
    budget: &mut usize,
    item: &mut impl FnMut(Source<'a>, Option<SyntaxNode>),
) {
    let Some((origin, body)) = source.resolve(skin).and_then(|(origin, definition)| {
        Some((origin, ast::Skin::cast(definition.clone())?.body()?))
    }) else {
        item(source, None);
        return;
    };
    let Some(remaining) = budget.checked_sub(1) else {
        item(origin, None);
        return;
    };
    *budget = remaining;
    for entry in body.items() {
        if let Some(spread) = ast::SkinSpread::cast(entry.syntax().clone()) {
            if let Some(skin) = spread.name() {
                visit_skin(origin, &name(skin), budget, item);
            }
        } else {
            item(origin, Some(entry.syntax().clone()));
        }
    }
}
