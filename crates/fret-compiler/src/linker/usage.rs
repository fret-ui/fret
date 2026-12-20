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
            for item in module.ast.items() {
                if matches!(item.syntax().kind(), K::Import | K::Reexport) {
                    continue;
                }
                for node in item.syntax().descendants() {
                    let (reference, context) =
                        if let Some(path) = ast::TokenPath::cast(node.clone()) {
                            (
                                path.head()
                                    .map(|t| t.text().to_owned())
                                    .collect::<Vec<_>>()
                                    .join("::"),
                                K::TokenPath,
                            )
                        } else if let Some(name) = ast::Name::cast(node.clone()) {
                            let Some(parent) = node.parent() else {
                                continue;
                            };
                            // A parameter or declaration with the same spelling is not a use.
                            if !matches!(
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
                                    | K::Consume
                                    | K::Provide
                                    | K::EdgeState
                                    | K::DirectivePayload
                                    | K::Choreo
                                    | K::Theme
                            ) {
                                continue;
                            }
                            if parent.kind() == K::Theme
                                && ast::child::<ast::Name>(parent)
                                    .is_some_and(|first| first.syntax().range() == node.range())
                            {
                                continue;
                            }
                            (name_text(&name), parent.kind())
                        } else {
                            continue;
                        };
                    let head = reference.split("::").next().unwrap_or_default();
                    names.insert(head.to_owned());
                    let Some(symbol) = self.resolve(id, &reference) else {
                        continue;
                    };
                    let relevant = match symbol.node.kind() {
                        K::Component => context == K::Node,
                        K::Skin => matches!(context, K::SkinSpread | K::NameExpr | K::CallExpr),
                        // Generic bodies may have no specialization to type check.
                        K::Extern => {
                            matches!(
                                context,
                                K::NameExpr | K::Writable | K::DirectivePayload | K::Choreo
                            ) && std::iter::successors(node.parent(), |p| p.parent()).any(|p| {
                                matches!(p.kind(), K::Component | K::FnDecl)
                                    && ast::child::<ast::TypeParams>(p).is_some()
                            })
                        }
                        K::Action => {
                            context == K::EmitOp
                                || std::iter::successors(node.parent(), |p| p.parent())
                                    .filter_map(|p| ast::DirectiveAttachment::cast(p.clone()))
                                    .any(|d| d.builtin() == Some(BuiltinDirective::Shortcut))
                        }
                        _ => false,
                    };
                    if relevant {
                        used.insert(symbol.identity());
                    }
                }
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
            for item in module.ast.items() {
                let node = item.syntax();
                let rule = match node.kind() {
                    K::Extern => "unused_extern",
                    K::Action => "dead_action",
                    K::Skin => "dead_skin",
                    K::Component => "dead_component",
                    _ => continue,
                };
                if Visibility::of(node) == Visibility::Private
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
