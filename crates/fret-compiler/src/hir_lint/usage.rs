//! Private declarations are tracked by identity, imports by their local spelling.
use super::*;
use std::collections::BTreeSet;

pub(super) fn check(
    spec: &crate::query::PackageSpec,
    inputs: &Inputs,
    r: &HirResolver<'_>,
    levels: &ResolvedLintConfig,
    report: &mut LintReport,
) {
    for (&file, path) in &spec.files {
        let Some(snapshot) = inputs.snapshots.get(&file) else {
            continue;
        };
        let tree = snapshot.items();
        let mut names = BTreeSet::new();
        let mut used = BTreeSet::new();
        for (id, h) in tree.items().iter() {
            if h.import.is_some() {
                continue;
            }
            let Some(b) = snapshot.hir().body(id) else {
                continue;
            };
            let owner = OwnerId::new(file, h.key);
            let typed = inputs.typed.get(&owner);
            let mut reference = |name: &str, target: Option<OwnerId>| {
                let head = name.split("::").next().unwrap_or_default();
                names.insert(head.to_owned());
                if let Some(def) =
                    target.or_else(|| r.universe.resolve(file, name).map(|s| s.owner))
                {
                    used.insert(def);
                }
            };
            let generic = |name: &str| {
                b.stmts()
                    .iter()
                    .any(|s| matches!(*s,HirStmt::Generic(k) if b.text(k)==Some(name)))
            };
            for (e, expr) in b.exprs().iter() {
                let target = match typed.and_then(|t| t.binding_targets.get(&e.index())) {
                    Some(sema::BindingTarget::Local(_) | sema::BindingTarget::Param(_)) => continue,
                    Some(sema::BindingTarget::Declaration(def, _)) => Some(*def),
                    _ => None,
                };
                if let HirExpr::TokenRef(segs, _) = *expr {
                    if let Some(name) = segs
                        .get(b.names())
                        .and_then(|s| s.first())
                        .and_then(|s| b.text(*s))
                    {
                        reference(name, None)
                    }
                } else if let Some(name) = sema::body_path_string(b, e)
                    && !generic(&name)
                {
                    reference(&name, target);
                }
            }
            for name in sema::lut::row_template_names(b) {
                reference(&name, None);
            }
            for n in b.nodes().values() {
                if let Some(name) = sema::nominal_name(b, n.tag) {
                    reference(&name, None)
                }
            }
            for t in b.types().values() {
                if let HirType::Named { path, .. } = *t
                    && let Some(name) = sema::nominal_name(b, path)
                    && !generic(&name)
                {
                    reference(&name, None)
                }
            }
        }
        for (id, h) in tree.items().iter() {
            if h.visibility != Visibility::Private || used.contains(&OwnerId::new(file, h.key)) {
                continue;
            }
            let code = match h.key.kind {
                ItemKind::Import => "unused_import",
                ItemKind::Action => "dead_action",
                ItemKind::Extern => "unused_extern",
                ItemKind::Component => "dead_component",
                ItemKind::Skin => "dead_skin",
                _ => continue,
            };
            let Some(rule) = crate::find_lint_rule(code) else {
                continue;
            };
            for (index, binder) in tree.binders(id).unwrap_or_default().iter().enumerate() {
                let Some(name) = tree.text(binder.name) else {
                    continue;
                };
                if h.key.kind == ItemKind::Import && names.contains(name) {
                    continue;
                }
                let span = snapshot
                    .source_map()
                    .binder(id, index)
                    .map(|s| (s.start, s.end));
                report.diagnostics.extend(Diagnostic::from_lint(
                    levels,
                    code,
                    inputs.paths.get(&file).unwrap_or(path),
                    span,
                    format!("{}: `{name}`", rule.summary),
                ));
            }
        }
    }
}
