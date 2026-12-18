//! Preserve the authored RowKey distinction before lowering it to a scalar type.

use super::{
    AstNode, BTreeSet, Controller, Expr, K, Source, SyntaxNode, ast, component_call, key, name,
    native_controller, ungroup,
};

pub(super) fn loses_identity(source: Source<'_>, loop_node: &ast::ForNode, expr: &Expr) -> bool {
    expr.syntax()
        .descendants()
        .filter_map(ast::FmtString::cast)
        .any(|format| {
            format.parts().any(|part| {
                let ast::FmtPart::Interpolation(hole) = part else {
                    return false;
                };
                hole.expression()
                    .and_then(|expr| declared_type(source, expr, 0))
                    .is_some_and(|(source, ty)| is_builtin_row_key(source, ty, 0))
            })
        })
        && loop_node
            .body()
            .is_some_and(|body| retains_state(source, body.syntax(), &mut BTreeSet::new()))
}

// Alias targets are scoped to their defining module, including across renamed imports.
fn unalias<'a>(
    mut source: Source<'a>,
    mut ty: ast::TypeExpr,
    depth: usize,
) -> Option<(Source<'a>, ast::TypeExpr)> {
    for _ in depth..128 {
        if let Some(inner) = ty.grouping().and_then(|group| group.inner()) {
            ty = inner;
            continue;
        }
        let Some((module, decl)) = source.resolve(&name(ty.name()?)) else {
            return Some((source, ty));
        };
        let Some(alias) = ast::TypeAlias::cast(decl.clone()) else {
            return Some((source, ty));
        };
        source = module;
        ty = alias.type_expr()?;
    }
    None
}

fn is_builtin_row_key(source: Source<'_>, ty: ast::TypeExpr, depth: usize) -> bool {
    unalias(source, ty, depth).is_some_and(|(module, ty)| {
        ty.name().map(name).as_deref() == Some("RowKey") && module.resolve("RowKey").is_none()
    })
}

// Follow declarations, including list element and struct field types. An unknown
// type is insufficient evidence, even if the binding happens to be named row_key.
fn declared_type<'a>(
    source: Source<'a>,
    expr: Expr,
    depth: usize,
) -> Option<(Source<'a>, ast::TypeExpr)> {
    if depth >= 16 {
        return None;
    }
    let expr = ungroup(expr)?;
    if let Expr::Field(field) = expr {
        let (owner, ty) = declared_type(source, field.receiver()?, depth + 1)?;
        let (owner, ty) = unalias(owner, ty, depth)?;
        let (module, decl) = owner.resolve(&name(ty.name()?))?;
        let member = field.member()?;
        let field = ast::Struct::cast(decl.clone())?
            .fields()
            .find(|field| key(field.key()).as_deref() == Some(member.text()))?;
        return Some((module, field.type_expr()?));
    }
    let Expr::Name(id) = expr else { return None };
    let binding = name(id.name()?);
    for scope in std::iter::successors(id.syntax().parent(), |node| node.parent()) {
        if let Some(loop_node) = ast::ForNode::cast(scope.clone())
            && let Some(binder) = loop_node.patterns().next().and_then(|p| p.binder())
            && let Some(binder) = binder.identifier()
            && binder.text() == binding
        {
            let iterable = ungroup(loop_node.source()?.iterable()?)?;
            if id.syntax().range().start < iterable.syntax().range().end {
                continue;
            }
            if let Expr::List(list) = iterable {
                return declared_type(source, list.elements().next()?, depth + 1);
            }
            let (module, list) = declared_type(source, iterable, depth + 1)?;
            let (module, list) = unalias(module, list, depth)?;
            return Some((module, list.arguments()?.types().next()?));
        }
        if matches!(scope.kind(), K::Body | K::ComponentBody | K::NodeBody) {
            for local in scope
                .children()
                .take_while(|node| node.range().start < id.syntax().range().start)
            {
                if matches!(local.kind(), K::State | K::Computed | K::Out)
                    && ast::child::<ast::Name>(&local).map(name).as_ref() == Some(&binding)
                {
                    return Some((source, ast::child(&local)?));
                }
                if let Some(local) = ast::Let::cast(local)
                    && let Some(binder) = local.pattern().and_then(|p| p.binder())
                    && binder.identifier().is_some_and(|id| id.text() == binding)
                {
                    return declared_type(source, local.expression()?, depth + 1);
                }
            }
        }
        if let Some(component) = ast::Component::cast(scope.clone())
            && let Some(params) = component.parameters()
            && let Some(param) = params
                .parameters()
                .find(|p| p.name().map(name).as_ref() == Some(&binding))
        {
            return Some((source, param.type_expr()?));
        }
    }
    let (module, decl) = source.resolve(&binding)?;
    Some((module, ast::child(decl)?))
}

fn retains_state(source: Source<'_>, body: &SyntaxNode, seen: &mut BTreeSet<(usize, u32)>) -> bool {
    body.descendants().any(|child| {
        if child.kind() == K::State {
            return true;
        }
        let Some(node) = ast::Node::cast(child) else {
            return false;
        };
        if let Some((module, component)) = component_call(source, &node) {
            return native_controller(&component) == Some(Controller::TextEdit)
                || seen.insert(module.at(component.syntax()))
                    && component
                        .body()
                        .is_some_and(|body| retains_state(module, body.syntax(), seen));
        }
        node.name()
            .is_some_and(|tag| Controller::for_tag(&name(tag)) == Some(Controller::TextEdit))
    })
}
