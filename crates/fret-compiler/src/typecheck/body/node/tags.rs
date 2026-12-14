//! Resolution of authored node names before property and ROM lowering.

use super::*;
use crate::catalog::{controller_key, wrapper_declares_tag};

pub(super) enum TagResolution {
    Component(usize, ast::Component),
    Builtin,
    Native,
    Catalog(ControlId),
    DeferredHost,
    Unresolved,
}

impl Checker<'_> {
    pub(super) fn resolve_node_tag(
        &self,
        module: usize,
        tag: &str,
        wrapped: Option<RootController>,
    ) -> TagResolution {
        if let Some(symbol) = self.program.resolve(module, tag)
            && let Some(component) = ast::Component::cast(symbol.node.clone())
        {
            return TagResolution::Component(symbol.module, component);
        }
        if let Some(control) = self.catalog_control(module, tag) {
            return TagResolution::Catalog(control);
        }
        // `headless::` names are wrapper protocol references. A bare node is
        // emitted with its authored spelling and needs a matching runtime tag.
        if nodes::Controller::for_node_tag(tag).is_some() {
            return TagResolution::Native;
        }
        if nodes::element_properties(tag).is_some() || tag == "custom" {
            return TagResolution::Builtin;
        }
        if let Some(RootController::Catalog(id)) = wrapped
            && let Some(control) = self.catalogs.get(id)
            && tag.split_once("::").map_or_else(
                || controller_key(tag) == controller_key(&control.key),
                |(package, key)| package == control.package && key == control.key,
            )
        {
            return TagResolution::Catalog(id);
        }
        if self.catalogs.has_host_tag(tag)
            || matches!(wrapped, Some(RootController::Host(Some(identity))) if self.wrapper_declares_tag(identity, tag))
        {
            return TagResolution::DeferredHost;
        }
        TagResolution::Unresolved
    }

    pub(in crate::typecheck) fn check_declaration_tags(&mut self) {
        let mut delegated_roots = BTreeSet::new();
        for &module in &self.active_modules {
            for component in self.program.modules[module].ast.components() {
                if let Some((origin, tag, Some(controller))) =
                    self.forwarded_root(module, &component, None)
                    && !matches!(
                        self.resolve_node_tag(origin, &tag, Some(controller)),
                        TagResolution::Unresolved
                    )
                {
                    delegated_roots.insert((origin, tag));
                }
            }
        }
        for module in self.active_modules.clone() {
            let source = &self.program.modules[module];
            for item in source.ast.items() {
                let declaration = item.syntax();
                let component = ast::Component::cast(declaration.clone());
                let origin = (module, declaration.range().start);
                let root = self
                    .checked
                    .structure
                    .verified_roots
                    .get(&origin)
                    .map(|root| root.syntax().range().start);
                let controller = component
                    .as_ref()
                    .and_then(|component| self.root_controller(module, component));
                let site = Site {
                    module,
                    owner: 0,
                    scope: Scope::Component,
                    pseudo: false,
                    reach: None,
                };
                for node in declaration.descendants().filter_map(ast::Node::cast) {
                    let Some(path) = node.name() else { continue };
                    let tag = name(&path);
                    let is_root = root == Some(node.syntax().range().start);
                    if matches!(
                        self.resolve_node_tag(
                            module,
                            &tag,
                            if is_root { controller } else { None }
                        ),
                        TagResolution::Unresolved
                    ) && !(is_root
                        && self.checked.structure.delegated_only.contains(&origin)
                        && delegated_roots.contains(&(module, tag.clone())))
                    {
                        self.unknown_node_tag(site, &path, &tag);
                    }
                }
            }
        }
    }

    fn wrapper_declares_tag(&self, (module, start, end): (usize, u32, u32), tag: &str) -> bool {
        self.program.modules[module]
            .ast
            .items()
            .filter_map(|item| {
                ast::Component::cast(item.syntax().clone())?
                    .wraps()?
                    .controller()
            })
            .find(|controller| controller.syntax().range() == TextRange::new(start, end))
            .is_some_and(|controller| wrapper_declares_tag(&name(&controller), tag))
    }

    pub(super) fn unknown_node_tag(&mut self, site: Site, path: &ast::Name, tag: &str) {
        let mut segments = path.segments();
        let range = segments.next().map(|first| {
            let start = first.range().start;
            let end = segments.last().unwrap_or(first).range().end;
            (start, end)
        });
        let suggestion = self
            .import_suggestions
            .suggest(self.fs, self.program, site.module, tag);
        let mut diagnostic = CompilerDiagnostic::error(
            "E202",
            self.path(site.module),
            range,
            format!("unknown node tag `{tag}`"),
        );
        if let Some(suggestion) = suggestion {
            diagnostic.message.push_str(&suggestion.detail);
            diagnostic.suggestion = suggestion.edit;
        }
        self.diagnostics.push(diagnostic);
    }
}
