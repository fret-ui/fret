//! Preserve the authored RowKey distinction before lowering it to a scalar type.

use super::{
    AstNode, BTreeSet, Controller, Expr, K, Lints, Source, SyntaxNode, ast, component_call, key,
    name, native_controller, ungroup,
};

impl Lints<'_, '_> {
    pub(super) fn list_loop(&mut self, node: &ast::ForNode) {
        let Some(source) = node
            .source()
            .filter(|source| source.virtualization().is_none())
        else {
            return;
        };
        let Some(iterable) = source.iterable().and_then(ungroup) else {
            return;
        };
        if matches!(iterable, Expr::List(_)) {
            return;
        }
        let key = source.key_expression();
        if key.as_ref().is_none_or(|expr| index_key(node, expr))
            && !positional_projection(self.source, node, &iterable)
        {
            self.emit(
                "for_missing_stable_key",
                key.as_ref().map_or(source.syntax(), AstNode::syntax),
                "key the loop by a stable item identity instead of its position",
            );
        }
        if inside_scroll(node) && unbounded_input(self.source, &iterable) {
            self.emit("unbounded_scroll_for_loop", iterable.syntax(),
                r#"use @virtual(...) or a virtualized list, tree or grid. For a small bounded list set unbounded_scroll_for_loop = "allow" under [lints] in fret.toml"#);
        }
    }
}

fn index_key(node: &ast::ForNode, expr: &Expr) -> bool {
    let Some(index) = node
        .patterns()
        .nth(1)
        .and_then(|pattern| pattern.binder())
        .and_then(|binder| binder.identifier())
    else {
        return false;
    };
    expr_depends_on_index(expr, index.text())
}

fn expr_depends_on_index(expr: &Expr, index_name: &str) -> bool {
    let references = |id: ast::NameExpr| id.name().map(name).as_deref() == Some(index_name);
    match ungroup(expr.clone()) {
        Some(Expr::Name(id)) => references(id),
        Some(Expr::Ternary(ternary)) => {
            let branches: Vec<_> = ternary.operands().skip(1).collect();
            !branches.is_empty()
                && branches
                    .iter()
                    .all(|branch| expr_depends_on_index(branch, index_name))
        }
        Some(Expr::Match(match_expr)) => {
            let arms: Vec<_> = match_expr.arms().filter_map(|arm| arm.value()).collect();
            !arms.is_empty()
                && arms
                    .iter()
                    .all(|arm| expr_depends_on_index(arm, index_name))
        }
        _ => expr
            .syntax()
            .descendants()
            .filter_map(ast::NameExpr::cast)
            .any(references),
    }
}

fn positional_projection(source: Source<'_>, node: &ast::ForNode, iterable: &Expr) -> bool {
    if !matches!(iterable, Expr::Field(_)) {
        return false;
    }
    let Some((owner, list)) = declared_type(source, iterable.clone(), 0) else {
        return false;
    };
    let Some(element) = list
        .arguments()
        .and_then(|args| args.types().next())
        .and_then(|ty| ty.name())
        .map(name)
    else {
        return false;
    };
    let unkeyed = element == "Color"
        || owner
            .resolve(&element)
            .and_then(|(_, decl)| ast::Struct::cast(decl.clone()))
            .is_some_and(|record| {
                record.fields().all(|field| {
                    field
                        .type_expr()
                        .and_then(|ty| ty.name())
                        .map(name)
                        .is_some_and(|ty| {
                            matches!(ty.as_str(), "Number" | "Color" | "Ratio" | "Length")
                        })
                })
            });
    unkeyed
        && node
            .body()
            .is_some_and(|body| !retains_state(source, body.syntax(), &mut BTreeSet::new()))
}

fn inside_scroll(node: &ast::ForNode) -> bool {
    for parent in std::iter::successors(node.syntax().parent(), |ancestor| ancestor.parent())
        .cloned()
        .filter_map(ast::Node::cast)
    {
        if parent.name().map(name).as_deref() == Some("scroll_view") {
            return true;
        }
        if super::has_directive(&parent, super::BuiltinDirective::Portal) {
            break;
        }
    }
    false
}

pub(super) enum LocalBinding {
    Let(Expr),
    Param(ast::Component, ast::Param),
    Other,
}

pub(super) fn resolve_local_binding(id: &ast::NameExpr, binding: &str) -> Option<LocalBinding> {
    for scope in std::iter::successors(id.syntax().parent(), |node| node.parent()) {
        if let Some(loop_node) = ast::ForNode::cast(scope.clone()) {
            let in_iterable = loop_node
                .source()
                .and_then(|s| s.iterable())
                .is_some_and(|iterable| id.syntax().range().start < iterable.syntax().range().end);
            if !in_iterable
                && loop_node.patterns().any(|pattern| {
                    pattern
                        .syntax()
                        .descendants()
                        .filter_map(ast::LocalBind::cast)
                        .any(|bind| bind.identifier().is_some_and(|tok| tok.text() == binding))
                })
            {
                return Some(LocalBinding::Other);
            }
        }
        if matches!(
            scope.kind(),
            K::Body | K::ComponentBody | K::NodeBody | K::PureBlock
        ) {
            for local in scope
                .children()
                .take_while(|node| node.range().start < id.syntax().range().start)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                if let Some(let_decl) = ast::Let::cast(local.clone())
                    && let Some(binder) = let_decl.pattern().and_then(|p| p.binder())
                    && binder.identifier().is_some_and(|tok| tok.text() == binding)
                {
                    return Some(
                        let_decl
                            .expression()
                            .map_or(LocalBinding::Other, LocalBinding::Let),
                    );
                }
                if matches!(local.kind(), K::State | K::Computed | K::Out)
                    && ast::child::<ast::Name>(&local).map(name).as_deref() == Some(binding)
                {
                    return Some(LocalBinding::Other);
                }
                if let Some(consume) = ast::Consume::cast(local)
                    && consume.local_name().map(name).as_deref() == Some(binding)
                {
                    return Some(LocalBinding::Other);
                }
            }
        }
        if let Some(component) = ast::Component::cast(scope.clone())
            && let Some(params) = component.parameters()
            && let Some(param) = params
                .parameters()
                .find(|p| p.name().map(name).as_deref() == Some(binding))
        {
            return Some(LocalBinding::Param(component, param));
        }
    }
    None
}

fn unbounded_extern_root(source: Source<'_>, expr: Expr, depth: usize) -> bool {
    if depth >= 16 {
        return false;
    }
    let Some(expr) = ungroup(expr) else {
        return false;
    };
    if let Expr::Field(field) = expr {
        return field
            .receiver()
            .is_some_and(|receiver| unbounded_extern_root(source, receiver, depth + 1));
    }
    let Expr::Name(id) = expr else {
        return false;
    };
    let Some(binding) = id.name().map(name) else {
        return false;
    };
    match resolve_local_binding(&id, &binding) {
        Some(LocalBinding::Let(init)) => unbounded_extern_root(source, init, depth + 1),
        Some(LocalBinding::Param(_, _) | LocalBinding::Other) => false,
        None => source
            .resolve(&binding)
            .is_some_and(|(_, decl)| ast::Extern::cast(decl.clone()).is_some()),
    }
}

fn unbounded_input(source: Source<'_>, iterable: &Expr) -> bool {
    unbounded_input_inner(source, iterable.clone(), 0)
}

fn unbounded_input_inner(source: Source<'_>, expr: Expr, depth: usize) -> bool {
    if depth >= 16 {
        return false;
    }
    let Some(expr) = ungroup(expr) else {
        return false;
    };
    if let Expr::Field(field) = expr {
        let Some(receiver) = field.receiver() else {
            return false;
        };
        let is_list_field = declared_type(source, Expr::Field(field), 0)
            .and_then(|(owner, ty)| unalias(owner, ty, 0))
            .and_then(|(_, ty)| ty.name())
            .map(name)
            .as_deref()
            == Some("List");
        return is_list_field && unbounded_extern_root(source, receiver, depth + 1);
    }
    let Expr::Name(id) = expr else {
        return false;
    };
    let Some(binding) = id.name().map(name) else {
        return false;
    };
    match resolve_local_binding(&id, &binding) {
        Some(LocalBinding::Let(init)) => unbounded_input_inner(source, init, depth + 1),
        Some(LocalBinding::Param(component, param)) => {
            if component.wraps().is_some() || param.default_value().is_some() {
                return false;
            }
            param
                .type_expr()
                .and_then(|ty| unalias(source, ty, 0))
                .and_then(|(_, ty)| ty.name())
                .map(name)
                .as_deref()
                == Some("List")
        }
        Some(LocalBinding::Other) => false,
        None => source
            .resolve(&binding)
            .is_some_and(|(_, decl)| ast::Extern::cast(decl.clone()).is_some()),
    }
}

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
