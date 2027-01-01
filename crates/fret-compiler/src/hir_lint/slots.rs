//! Resolve fill diagnostics against the destination contract and lexical fallbacks.
use super::*;
use std::collections::BTreeSet;

fn slot_label(name: &str) -> &str {
    if name.is_empty() { "(default)" } else { name }
}
impl Walk<'_> {
    pub(super) fn statement_span(&self, stmt: &HirStmt) -> Option<(u32, u32)> {
        let item = self.snapshot.item_id(self.owner.local)?;
        self.snapshot
            .source_map()
            .statements(item, self.b)
            .find_map(|(i, s)| {
                std::ptr::eq(self.b.stmts().get(i)?, stmt).then_some((s.start, s.end))
            })
    }
    pub(super) fn slot_fills(&mut self, node: &HirNode, target: OwnerId, r: &HirResolver<'_>) {
        let b = self.b;
        let Some(stmts) = sema::component::node_body_block(b, node).and_then(|x| b.block(x)) else {
            return;
        };
        let Some(contract) = r.universe.component_contract(target) else {
            return;
        };
        let package = |owner: OwnerId| self.inputs.scopes.get(&owner.file).map(|s| s.package);
        let external = package(target) != package(self.owner);
        let mut fills = Vec::new();
        let mut default = None;
        for s in stmts {
            match *s {
                HirStmt::Control(Control::Fill(_), _) | HirStmt::Forward(_) => {
                    let (name, block, forwarded) = match *s {
                        HirStmt::Control(Control::Fill(_), block) => {
                            (block_name(b, block).unwrap_or_default(), block, false)
                        }
                        HirStmt::Forward(id)
                            if let Some(f) = b.forwards().get(id)
                                && f.kind == ForwardKind::Slot =>
                        {
                            (
                                f.inner.and_then(|key| b.text(key)).unwrap_or_default(),
                                f.payload,
                                true,
                            )
                        }
                        _ => continue,
                    };
                    let args = b.block(block).unwrap_or_default();
                    let span = self.statement_span(s);
                    if external && let Some(slot) = contract.slots.get(name) {
                        let mut positional = 0;
                        for arg in args {
                            if let HirStmt::Control(Control::Bind(false), a) = *arg
                                && !b
                                    .block(a)
                                    .unwrap_or_default()
                                    .iter()
                                    .any(|s| matches!(s, HirStmt::Label(_)))
                            {
                                positional += 1;
                            }
                        }
                        if positional > 0
                            && positional == slot.fields.len()
                            && let Some(first) = slot.fields.first()
                        {
                            self.report.diagnostics.extend(Diagnostic::from_lint(self.levels,"positional_slot_fill_cross_package",self.path,span,format!("use named binders such as `{}: local` to keep this fill compatible with changes to slot `{}`",first.0,slot_label(name))));
                        }
                    }
                    let unconditional = !args.iter().any(|s| matches!(s, HirStmt::Expr(_)));
                    let fallback=args.iter().any(|s|matches!(s,HirStmt::Control(Control::Scope,payload) if b.block(*payload).unwrap_or_default().iter().any(|child|matches!(child,HirStmt::Control(Control::Scope,_)))));
                    fills.push((name, span, unconditional && (!forwarded || fallback)));
                }
                HirStmt::Node(id) => {
                    if let Some((start, end)) = sema::checked_span(self.snapshot, self.owner, id) {
                        default = Some((default.map_or(start, |(x, _)| x), end));
                    }
                }
                _ => {}
            }
        }
        if default.is_some() {
            fills.push(("", default, true));
        }
        if fills.len() < 2 {
            return;
        }
        let Some((snap, _, callee)) = r.universe.body(target) else {
            return;
        };
        let sites: Vec<_> = callee
            .slots()
            .iter()
            .filter_map(|(id, slot)| {
                Some((
                    slot.name.and_then(|n| callee.text(n)).unwrap_or_default(),
                    sema::checked_span(snap, target, id)?,
                ))
            })
            .collect();
        let mut seen = BTreeSet::new();
        for &(name, span, unconditional) in &fills {
            if !contract.slots.contains_key(name) {
                continue;
            }
            let mut covered = BTreeSet::new();
            if !seen.contains(name) {
                if unconditional {
                    seen.insert(name);
                }
                // Every occurrence must be hidden. Alternative branches can have different parents.
                for &(_, (start, end)) in sites.iter().filter(|(key, _)| *key == name) {
                    if let Some(&(outer, _)) = sites.iter().find(|&&(key, (a, z))| {
                        a < start
                            && end <= z
                            && fills.iter().any(|&(n, _, replaces)| replaces && n == key)
                    }) {
                        covered.insert(outer);
                    } else {
                        covered.clear();
                        break;
                    }
                }
            } else {
                covered.insert(name);
            }
            if covered.is_empty() {
                continue;
            }
            let plural = if covered.len() > 1 { "fills" } else { "fill" };
            let labels = covered
                .into_iter()
                .map(|k| format!("`{}`", slot_label(k)))
                .collect::<Vec<_>>()
                .join(", ");
            self.report.diagnostics.extend(Diagnostic::from_lint(
                self.levels,
                "shadowed_slot_fill",
                self.path,
                span,
                format!(
                    "fill for slot `{}` is shadowed by the {plural} for {labels}",
                    slot_label(name)
                ),
            ));
        }
    }
}
