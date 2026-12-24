//! Count references by linked declaration, but imports by their local spelling.
use super::*;

impl LinkedProgram {
    pub(crate) fn lint_usage(
        &self,
        referenced: impl Iterator<Item = (usize, u32)>,
        rows: &[(usize, String, String)],
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) {
        let config = &self.packages[self.root].manifest.lints;
        if [
            "unused_import",
            "dead_component",
            "dead_skin",
            "dead_action",
            "unused_extern",
        ]
        .iter()
        .all(|name| config.effective_level(name) == Some(crate::LintLevel::Allow))
        {
            return;
        }
        // Start with resolved extern reads/writes (including places), mount entries and row templates.
        let mut used: FxHashSet<_> = referenced.collect();
        for (id, module) in self.modules.iter().enumerate() {
            if module.package != self.root {
                continue;
            }
            let mut names: FxHashSet<_> = rows
                .iter()
                .filter(|(module, _, _)| *module == id)
                .filter_map(|(_, name, _)| name.split("::").next().map(str::to_owned))
                .collect();
            let mut walker = UsageWalker {
                program: self,
                module: id,
                names: &mut names,
                used: &mut used,
                value_scopes: Vec::new(),
                type_scopes: Vec::new(),
                in_generic: false,
            };
            for item in module.ast.items() {
                if matches!(item.syntax().kind(), K::Import | K::Reexport) {
                    continue;
                }
                walker.walk(item.syntax());
            }
            for edge in &self.imports[id] {
                if Visibility::of(&edge.node) != Visibility::Private
                    || edge.node.kind() == K::Reexport
                {
                    continue;
                }
                let mut check = |alias: ast::Name| {
                    let name = name_text(&alias);
                    if !names.contains(&name) {
                        self.usage_warning(
                            module,
                            alias.syntax(),
                            "unused_import",
                            &name,
                            diagnostics,
                        );
                    }
                };
                if let Some(selection) = ast::child::<ast::ImportList>(&edge.node) {
                    for item in selection.items() {
                        if let Some(alias) = item.alias().or_else(|| item.name()) {
                            check(alias);
                        }
                    }
                } else if let Some(alias) = ast::child::<ast::Name>(&edge.node) {
                    check(alias);
                }
            }
        }
        for (id, module) in self.modules.iter().enumerate() {
            if module.package != self.root {
                continue;
            }
            for item in module.ast.items_with_bus_members() {
                let node = item.syntax();
                let rule = match node.kind() {
                    K::Extern => "unused_extern",
                    K::Action => "dead_action",
                    K::Skin => "dead_skin",
                    K::Component => "dead_component",
                    _ => continue,
                };
                let owner = node.parent().filter(|parent| parent.kind() == K::BusDecl);
                if Visibility::of(owner.unwrap_or(node)) == Visibility::Private
                    && !used.contains(&(id, node.range().start))
                    && let Some(name) = ast::child::<ast::Name>(node)
                {
                    self.usage_warning(module, name.syntax(), rule, &name_text(&name), diagnostics);
                }
            }
        }
    }

    fn usage_warning(
        &self,
        module: &LinkedModule,
        site: &SyntaxNode,
        rule: &str,
        name: &str,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) {
        let range = site.range();
        if let Some(spec) = crate::find_lint_rule(rule) {
            diagnostics.extend(CompilerDiagnostic::from_lint(
                &self.packages[module.package].manifest.lints,
                rule,
                &module.path,
                Some((range.start, range.end)),
                format!("{}: `{name}`", spec.summary),
            ));
        }
    }
}

struct UsageWalker<'a> {
    program: &'a LinkedProgram,
    module: usize,
    names: &'a mut FxHashSet<String>,
    used: &'a mut FxHashSet<(usize, u32)>,
    value_scopes: Vec<FxHashSet<String>>,
    type_scopes: Vec<FxHashSet<String>>,
    in_generic: bool,
}

impl UsageWalker<'_> {
    fn is_value_shadowed(&self, name: &str) -> bool {
        self.value_scopes.iter().any(|scope| scope.contains(name))
    }

    fn is_type_shadowed(&self, name: &str) -> bool {
        self.type_scopes.iter().any(|scope| scope.contains(name))
    }

    fn bind_value(&mut self, name: String) {
        if name != "_"
            && !name.is_empty()
            && let Some(scope) = self.value_scopes.last_mut()
        {
            scope.insert(name);
        }
    }

    fn bind_local(&mut self, bind: Option<ast::LocalBind>) {
        if let Some(ident) = bind.and_then(|b| b.identifier()) {
            self.bind_value(ident.text().to_owned());
        }
    }

    fn bind_pattern(&mut self, node: &SyntaxNode) {
        for bind in node.descendants().filter_map(ast::LocalBind::cast) {
            self.bind_local(Some(bind));
        }
    }

    fn push_type_params(&mut self, params: Option<ast::TypeParams>) -> bool {
        let Some(params) = params else {
            return false;
        };
        let scope = params
            .names()
            .map(|token| token.text().to_owned())
            .collect();
        self.type_scopes.push(scope);
        true
    }

    fn walk(&mut self, node: &SyntaxNode) {
        match node.kind() {
            K::Component => {
                if let Some(component) = ast::Component::cast(node.clone()) {
                    let prev_generic = self.in_generic;
                    let has_type_params = self.push_type_params(component.type_params());
                    if has_type_params {
                        self.in_generic = true;
                    }
                    self.value_scopes.push(FxHashSet::default());
                    if let Some(params) = component.parameters() {
                        for param in params.parameters() {
                            if let Some(ty) = param.type_expr() {
                                self.walk(ty.syntax());
                            }
                            if let Some(default) = param.default_value() {
                                self.walk(default.syntax());
                            }
                            if let Some(caps) = param.root_capabilities() {
                                self.walk(caps.syntax());
                            }
                            if let Some(name) = param.name() {
                                self.bind_value(name_text(&name));
                            }
                        }
                    }
                    if let Some(wraps) = component.wraps() {
                        self.walk(wraps.syntax());
                    }
                    if let Some(body) = component.body() {
                        for child in body.syntax().children() {
                            self.walk(&child);
                        }
                    }
                    self.value_scopes.pop();
                    if has_type_params {
                        self.type_scopes.pop();
                    }
                    self.in_generic = prev_generic;
                }
            }
            K::FnDecl => {
                if let Some(func) = ast::FnDecl::cast(node.clone()) {
                    let prev_generic = self.in_generic;
                    let has_type_params = self.push_type_params(func.type_params());
                    if has_type_params {
                        self.in_generic = true;
                    }
                    self.value_scopes.push(FxHashSet::default());
                    if let Some(params) = func.parameters() {
                        for param in params.parameters() {
                            if let Some(ty) = param.type_expr() {
                                self.walk(ty.syntax());
                            }
                            if let Some(default) = param.default_value() {
                                self.walk(default.syntax());
                            }
                            self.bind_local(param.binder());
                        }
                    }
                    for child in node.children() {
                        if matches!(child.kind(), K::Name | K::TypeParams | K::FnParams) {
                            continue;
                        }
                        self.walk(&child);
                    }
                    self.value_scopes.pop();
                    if has_type_params {
                        self.type_scopes.pop();
                    }
                    self.in_generic = prev_generic;
                }
            }
            K::Skin => {
                if let Some(skin) = ast::Skin::cast(node.clone()) {
                    self.value_scopes.push(FxHashSet::default());
                    for param in skin.parameters() {
                        if let Some(ty) = param.type_expr() {
                            self.walk(ty.syntax());
                        }
                        if let Some(default) = param.default_value() {
                            self.walk(default.syntax());
                        }
                        if let Some(name) = param.name() {
                            self.bind_value(name_text(&name));
                        }
                    }
                    if let Some(body) = skin.body() {
                        self.walk(body.syntax());
                    }
                    self.value_scopes.pop();
                }
            }
            K::Struct | K::Enum | K::TypeAlias => {
                let has_type_params = self.push_type_params(ast::child::<ast::TypeParams>(node));
                for child in node.children() {
                    if child.kind() != K::TypeParams {
                        self.walk(&child);
                    }
                }
                if has_type_params {
                    self.type_scopes.pop();
                }
            }
            K::Body
            | K::NodeBody
            | K::Handler
            | K::PureBlock
            | K::SkinBody
            | K::SkinLeafBody
            | K::ModPartBody => {
                self.value_scopes.push(FxHashSet::default());
                for child in node.children() {
                    self.walk(&child);
                }
                self.value_scopes.pop();
            }
            K::Let | K::PureAlias => {
                for child in node.children() {
                    if child.kind() != K::LetPattern {
                        self.walk(&child);
                    }
                }
                for child in node.children().filter(|c| c.kind() == K::LetPattern) {
                    self.bind_pattern(&child);
                }
            }
            K::State | K::Computed | K::Out => {
                for child in node.children() {
                    self.walk(&child);
                }
                if !self.value_scopes.is_empty()
                    && let Some(name) = ast::child::<ast::Name>(node)
                {
                    self.bind_value(name_text(&name));
                }
            }
            K::Consume => {
                if let Some(consume) = ast::Consume::cast(node.clone()) {
                    if let Some(context) = consume.context() {
                        self.record_name(&context, K::Consume);
                    }
                    if let Some(ty) = consume.type_expr() {
                        self.walk(ty.syntax());
                    }
                    if let Some(default) = consume.default_value() {
                        self.walk(default.syntax());
                    }
                    if let Some(local) = consume.local_name() {
                        self.bind_value(name_text(&local));
                    }
                }
            }
            K::ForNode => {
                if let Some(loop_node) = ast::ForNode::cast(node.clone()) {
                    if let Some(source) = loop_node.source() {
                        self.walk(source.syntax());
                    }
                    self.value_scopes.push(FxHashSet::default());
                    for pattern in loop_node.patterns() {
                        self.bind_pattern(pattern.syntax());
                    }
                    for child in node.children() {
                        if matches!(child.kind(), K::ForSource | K::LetPattern) {
                            continue;
                        }
                        self.walk(&child);
                    }
                    self.value_scopes.pop();
                }
            }
            K::FillSlot => {
                if let Some(fill) = ast::FillSlot::cast(node.clone()) {
                    self.value_scopes.push(FxHashSet::default());
                    for arg in fill.arguments() {
                        self.bind_local(arg.binder());
                    }
                    if let Some(body) = fill.body() {
                        self.walk(body.syntax());
                    }
                    self.value_scopes.pop();
                }
            }
            K::On => {
                if let Some(on) = ast::On::cast(node.clone()) {
                    self.value_scopes.push(FxHashSet::default());
                    for field in on.binding_fields() {
                        self.bind_local(field.binder());
                    }
                    for child in node.children() {
                        if matches!(child.kind(), K::EventKey | K::BindField) {
                            continue;
                        }
                        self.walk(&child);
                    }
                    self.value_scopes.pop();
                }
            }
            K::IfNode => {
                if let Some(if_node) = ast::IfNode::cast(node.clone()) {
                    for directive in if_node.directives() {
                        self.walk(directive.syntax());
                    }
                    let mut pushed = false;
                    if let Some(cond) = if_node.condition() {
                        if let Some(if_let) = cond.let_condition() {
                            if let Some(expr) = if_let.expression() {
                                self.walk(expr.syntax());
                            }
                            if let Some(pattern) = if_let.pattern() {
                                self.walk(pattern.syntax());
                                self.value_scopes.push(FxHashSet::default());
                                pushed = true;
                                self.bind_pattern(pattern.syntax());
                            }
                        } else if let Some(expr) = cond.expression() {
                            self.walk(expr.syntax());
                        }
                    }
                    if let Some(then_body) = if_node.then_body() {
                        self.walk(then_body.syntax());
                    }
                    if pushed {
                        self.value_scopes.pop();
                    }
                    if let Some(else_branch) = if_node.else_branch() {
                        self.walk(else_branch.syntax());
                    }
                }
            }
            K::IfHandler => {
                if let Some(if_handler) = ast::IfHandler::cast(node.clone()) {
                    let mut pushed = false;
                    if let Some(cond) = if_handler.condition() {
                        if let Some(if_let) = cond.let_condition() {
                            if let Some(expr) = if_let.expression() {
                                self.walk(expr.syntax());
                            }
                            if let Some(pattern) = if_let.pattern() {
                                self.walk(pattern.syntax());
                                self.value_scopes.push(FxHashSet::default());
                                pushed = true;
                                self.bind_pattern(pattern.syntax());
                            }
                        } else if let Some(expr) = cond.expression() {
                            self.walk(expr.syntax());
                        }
                    }
                    if let Some(then_body) = if_handler.then_body() {
                        self.walk(then_body.syntax());
                    }
                    if pushed {
                        self.value_scopes.pop();
                    }
                    if let Some(else_branch) = if_handler.else_branch() {
                        self.walk(else_branch.syntax());
                    }
                }
            }
            K::NodeArm | K::HandlerArm | K::ValueArm => {
                let pattern = ast::child::<ast::Pattern>(node);
                if let Some(pattern) = &pattern {
                    self.walk(pattern.syntax());
                }
                self.value_scopes.push(FxHashSet::default());
                if let Some(pattern) = &pattern {
                    self.bind_pattern(pattern.syntax());
                }
                for child in node.children() {
                    if child.kind() != K::Pattern {
                        self.walk(&child);
                    }
                }
                self.value_scopes.pop();
            }
            K::TokenPath => {
                if let Some(path) = ast::TokenPath::cast(node.clone()) {
                    let reference = path
                        .head()
                        .map(|t| t.text().to_owned())
                        .collect::<Vec<_>>()
                        .join("::");
                    let head = reference.split("::").next().unwrap_or_default();
                    if !head.is_empty() {
                        self.names.insert(head.to_owned());
                    }
                }
            }
            K::Name => {
                if let Some(name) = ast::Name::cast(node.clone()) {
                    for turbofish in name.turbofishes() {
                        self.walk(turbofish.syntax());
                    }
                    if let Some(parent) = node.parent() {
                        // A parameter or declaration with the same spelling is not a use.
                        if matches!(
                            parent.kind(),
                            K::Node
                                | K::TypeExpr
                                | K::NameExpr
                                | K::CallExpr
                                | K::Writable
                                | K::EmitOp
                                | K::SkinSpread
                                | K::VariantName
                                | K::Track
                                | K::WrapsClause
                                | K::ModOverride
                                | K::Provide
                                | K::EdgeState
                                | K::DirectivePayload
                                | K::Choreo
                                | K::Theme
                        ) && !(parent.kind() == K::Theme
                            && ast::child::<ast::Name>(parent)
                                .is_some_and(|first| first.syntax().range() == node.range()))
                        {
                            self.record_name(&name, parent.kind());
                        }
                    }
                }
            }
            _ => {
                for child in node.children() {
                    self.walk(&child);
                }
            }
        }
    }

    fn record_name(&mut self, name: &ast::Name, context: K) {
        let node = name.syntax();
        let reference = name_text(name);
        let head = reference.split("::").next().unwrap_or_default();
        let qualified = reference.contains("::");
        let action_site =
            context == K::EmitOp || is_input_prompt_action_arg(node) || is_shortcut_arg(node);
        if context == K::TypeExpr && !qualified && self.is_type_shadowed(head) {
            return;
        }
        if matches!(context, K::NameExpr | K::Writable)
            && !action_site
            && !qualified
            && self.is_value_shadowed(head)
        {
            return;
        }
        self.names.insert(head.to_owned());
        let Some(symbol) = self.program.resolve(self.module, &reference) else {
            return;
        };
        let relevant = match symbol.node.kind() {
            K::Component => context == K::Node,
            K::Skin => matches!(context, K::SkinSpread | K::NameExpr | K::CallExpr),
            // Generic bodies may have no specialization to type check.
            K::Extern => {
                matches!(
                    context,
                    K::NameExpr | K::Writable | K::DirectivePayload | K::Choreo
                ) && self.in_generic
            }
            K::Action => action_site,
            _ => false,
        };
        if relevant {
            self.used.insert(symbol.identity());
        }
    }
}

fn is_input_prompt_action_arg(name_node: &SyntaxNode) -> bool {
    let Some(name_expr) = name_node.parent().filter(|p| p.kind() == K::NameExpr) else {
        return false;
    };
    let Some(arg) = name_expr.parent().cloned().and_then(ast::Arg::cast) else {
        return false;
    };
    let Some(call) = arg.syntax().parent().cloned().and_then(ast::CallExpr::cast) else {
        return false;
    };
    call.name().map(|n| name_text(&n)).as_deref() == Some("input_prompt")
        && call
            .arguments()
            .next()
            .is_some_and(|first| first.syntax().range() == arg.syntax().range())
}

fn is_shortcut_arg(name_node: &SyntaxNode) -> bool {
    std::iter::successors(name_node.parent(), |p| p.parent())
        .filter_map(|p| ast::DirectiveAttachment::cast(p.clone()))
        .any(|d| d.builtin() == Some(BuiltinDirective::Shortcut))
}
