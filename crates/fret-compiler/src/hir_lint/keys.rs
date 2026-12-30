//! Key identity and cardinality across feasible branches and virtual rows.
use super::*;
use std::collections::BTreeSet;
fn retained(
    b: &BodyHir,
    a: Block,
    owner: OwnerId,
    u: &sema::SemaUniverse<'_>,
    seen: &mut BTreeSet<OwnerId>,
) -> bool {
    let mut stack = vec![a];
    while let Some(a) = stack.pop() {
        for s in b.block(a).unwrap_or_default() {
            match *s {
                HirStmt::Declare(Declaration::State, _) => return true,
                HirStmt::Control(_, a) => stack.push(a),
                HirStmt::Node(h) => {
                    if let Some(n) = b.nodes().get(h) {
                        let tag = sema::nominal_name(b, n.tag).unwrap_or_default();
                        if Controller::for_node_tag(&tag) == Some(Controller::TextEdit) {
                            return true;
                        }
                        if let Some(sym) = u.resolve(owner.file, &tag)
                            && seen.len() < 64
                            && seen.insert(sym.owner)
                            && let Some((_, _, c)) = u.body(sym.owner)
                            && retained(c, c.root().fields, sym.owner, u, seen)
                        {
                            return true;
                        }
                        stack.push(n.children);
                    }
                }
                _ => {}
            }
        }
    }
    false
}
fn row_type(
    b: &BodyHir,
    t: Handle<HirType>,
    o: OwnerId,
    u: &sema::SemaUniverse<'_>,
    depth: u8,
) -> bool {
    if depth > 16 {
        return false;
    }
    let Some(&HirType::Named { path, args, .. }) = b.types().get(t) else {
        return false;
    };
    let n = sema::nominal_name(b, path).unwrap_or_default();
    if let Some(sym) = u.resolve(o.file, &n) {
        return sym.kind == ItemKind::TypeAlias
            && u.body(sym.owner).is_some_and(|(_, _, b)| {
                b.types()
                    .iter()
                    .any(|(t, _)| row_type(b, t, sym.owner, u, depth + 1))
            });
    }
    n == "RowKey"
        || n == "List"
            && b.block(args)
                .unwrap_or_default()
                .iter()
                .any(|s| matches!(*s,HirStmt::Type(t) if row_type(b,t,o,u,depth+1)))
}
type KeySite = (NodeId, Option<NodeId>, BTreeMap<String, String>, ExprId);
impl Walk<'_> {
    pub(super) fn row_identity(&mut self, a: Block, e: ExprId, r: &HirResolver<'_>) {
        let b = self.b;
        let Some(t) = self.inputs.typed.get(&self.owner) else {
            return;
        };
        let u = r.universe;
        let loses = descendants(b, e).iter().any(|&i| {
            let Some(HirExpr::FmtString(args)) = b.exprs().get(i) else {
                return false;
            };
            args.get(b.args())
                .unwrap_or_default()
                .iter()
                .filter_map(arg_value)
                .any(|h| {
                    t.expr_type(h).and_then(|ty| t.types.as_primitive(ty))
                        == Some(sema::types::PrimitiveType::U64)
                })
        });
        if loses
            && retained(b, a, self.owner, u, &mut BTreeSet::new())
            && (b
                .types()
                .iter()
                .any(|(t, _)| row_type(b, t, self.owner, u, 0))
                || u.snapshot(self.owner.file).is_some_and(|snap| {
                    snap.items().items().iter().any(|(id, h)| {
                        h.key.kind == ItemKind::Struct
                            && snap.hir().body(id).is_some_and(|b| {
                                b.types()
                                    .iter()
                                    .any(|(t, _)| row_type(b, t, self.owner, u, 0))
                            })
                    })
                }))
        {
            self.lint(
                e,
                "duplicate_or_shadowed_key",
                "formatting a RowKey can alias retained state; use the original key",
            );
        }
    }
    pub(super) fn virtual_rows(
        &mut self,
        n: &HirNode,
        callee: Option<&sema::ComponentContract>,
        r: &HirResolver<'_>,
    ) {
        let b = self.b;
        let Some(c) = callee else { return };
        let (extent, slot) = if c.parameters.contains_key("row_extent") {
            ("row_extent", "cell")
        } else if c.parameters.contains_key("estimated_extent") {
            ("estimated_extent", "item")
        } else {
            return;
        };
        if !r.universe.body(c.owner).is_some_and(|(_, _, body)| {
            body.attachments().values().iter().any(|a| {
                a.kind == AttachmentKind::Directive(fret_syntax::BuiltinDirective::Virtual)
            })
        }) || sema::component::node_prop_expr(b, n, "orientation")
            .and_then(|e| sema::dot_member_name(b, e))
            == Some("Horizontal")
        {
            return;
        }
        let mut sites = Vec::new();
        sites.extend(sema::component::node_prop_expr(b, n, extent));
        let mut stack = vec![n.children];
        while let Some(a) = stack.pop() {
            for &s in b.block(a).unwrap_or_default() {
                match s {
                    HirStmt::Control(Control::Fill(_), a) if block_name(b, a) != Some(slot) => {}
                    HirStmt::Control(_, a) => stack.push(a),
                    HirStmt::Node(h) => {
                        if let Some(child) = b.nodes().get(h)
                            && sema::component::node_prop_expr(b, child, "a11y")
                                .and_then(|e| sema::dot_member_name(b, e))
                                != Some("decorative")
                            && sema::nominal_name(b, child.tag).as_deref() != Some("spacer")
                        {
                            sites.extend(sema::component::node_prop_expr(b, child, "h"))
                        }
                    }
                    _ => {}
                }
            }
        }
        for e in sites {
            if matches!(numeric(b, e), Some((_, "px" | "dp"))) {
                self.lint(
                    e,
                    "fixed_virtual_row_extent",
                    "use a text-scale-aware virtual row extent",
                );
            }
        }
    }
    pub(super) fn keys(&mut self) {
        let b = self.b;
        let mut found = BTreeMap::<String, Vec<KeySite>>::new();
        let mut stack = vec![(b.root().fields, None, BTreeMap::new())];
        while let Some((a, parent, guard)) = stack.pop() {
            for &s in b.block(a).unwrap_or_default() {
                match s {
                    HirStmt::Node(h) => {
                        if let Some(n) = b.nodes().get(h) {
                            if let Some(e) = sema::component::node_prop_expr(b, n, "key")
                                && let Some(&HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) =
                                    b.exprs().get(e)
                                && let Some(key) = b.text(k).and_then(sema::decode_literal_string)
                            {
                                let sites = found.entry(key).or_default();
                                sites.push((h, parent, guard.clone(), e));
                            }
                            stack.push((n.children, Some(h), guard.clone()));
                        }
                    }
                    HirStmt::Control(Control::If | Control::IfLet, block) => {
                        let items = b.block(block).unwrap_or_default();
                        let condition = items.iter().find_map(|s| match *s {
                            HirStmt::Control(Control::Scope, a) => result(b, a),
                            HirStmt::Expr(e) => Some(e),
                            _ => None,
                        });
                        for s in items {
                            let HirStmt::Control(c, a) = *s else { continue };
                            let yes = !matches!(c, Control::Else | Control::If | Control::IfLet);
                            let mut g = guard.clone();
                            // Arms remain exclusive even for opaque predicates.
                            g.insert(format!("{block:?}"), yes.to_string());
                            match condition.and_then(|e| b.exprs().get(e)) {
                                Some(HirExpr::Literal(Literal::Bool(v))) if *v != yes => continue,
                                Some(&HirExpr::Ident(k)) => {
                                    g.insert(
                                        b.text(k).unwrap_or_default().to_owned(),
                                        yes.to_string(),
                                    );
                                }
                                Some(&HirExpr::Unary {
                                    op: UnaryOp::Not,
                                    expr,
                                }) => {
                                    g.insert(
                                        sema::body_path_string(b, expr).unwrap_or_default(),
                                        (!yes).to_string(),
                                    );
                                }
                                Some(&HirExpr::Binary {
                                    op: BinaryOp::Equal,
                                    lhs,
                                    rhs,
                                }) if yes => {
                                    if let (Some(name), Some(case)) = (
                                        sema::body_path_string(b, lhs),
                                        sema::dot_member_name(b, rhs),
                                    ) {
                                        g.insert(name, case.to_owned());
                                    }
                                }
                                _ => {}
                            }
                            stack.push((a, parent, g));
                        }
                    }
                    HirStmt::Control(Control::Match, a) => {
                        for (i, s) in b.block(a).unwrap_or_default().iter().enumerate() {
                            if let HirStmt::Control(Control::Arm, arm) = *s {
                                let mut g = guard.clone();
                                g.insert(format!("{a:?}"), i.to_string());
                                stack.push((arm, parent, g));
                            }
                        }
                    }
                    HirStmt::Forward(h) => {
                        if let Some(f) = b.forwards().get(h) {
                            stack.push((f.payload, parent, guard.clone()));
                        }
                    }
                    HirStmt::Control(_, a) => stack.push((a, parent, guard.clone())),
                    _ => {}
                }
            }
        }
        for sites in found.values_mut() {
            sites.sort_by_key(|(_, _, _, e)| sema::checked_span(self.snapshot, self.owner, *e));
            for (i, &(node, parent, ref guard, e)) in sites.iter().enumerate() {
                if sites.iter().take(i).any(|(prior, p, g, _)| {
                    (*p == parent
                        || sema::checked_span(self.snapshot, self.owner, *prior)
                            .zip(sema::checked_span(self.snapshot, self.owner, node))
                            .is_some_and(|((a, z), (x, y))| a < x && y < z))
                        && g.iter()
                            .all(|(k, v)| guard.get(k).is_none_or(|other| other == v))
                }) {
                    self.lint(
                        e,
                        "duplicate_or_shadowed_key",
                        "this key duplicates a sibling or shadows an ancestor",
                    );
                }
            }
        }
    }
}
