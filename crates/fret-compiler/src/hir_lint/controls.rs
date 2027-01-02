//! Control contracts and inherited facts used by the package walk.
use super::*;
use crate::model::nodes::Controller;
use fret_syntax::BuiltinDirective as D;
type Props<'b> = BTreeMap<&'b str, (Handle<HirAttr>, ExprId)>;
fn arg(b: &BodyHir, a: &Attachment, key: &str) -> Option<ExprId> {
    a.args.get(b.args())?.iter().find_map(|v| match *v {
        HirArg::Named(k, e) if b.text(k) == Some(key) => Some(e),
        _ => None,
    })
}
impl Walk<'_> {
    pub(super) fn structure(&mut self) {
        let b = self.b;
        let Some(item) = self.snapshot.item_id(self.owner.local) else {
            return;
        };
        let wrapped = b.stmts().iter().find_map(|s| match *s {
            HirStmt::Wraps(e, _) => Controller::for_tag(&sema::body_path_string(b, e)?),
            _ => None,
        });
        let portal = b
            .attachments()
            .values()
            .iter()
            .any(|a| a.kind == AttachmentKind::Directive(D::Portal));
        let config = |c: Controller, fields| {
            b.block(fields).unwrap_or_default().iter().any(|s| {
                let HirStmt::Binder(k) = *s else { return false };
                let Some(name) = b.text(k) else { return false };
                c.output_type(name).is_none()
                    && (c.property(name).is_some()
                        || matches!((c, name), (Controller::HoldButton, "hold_duration"))
                        || crate::model::nodes::controller_stale_config_alias(c, name).is_some())
            })
        };
        for (index, range) in self.snapshot.source_map().statements(item, b) {
            let Some(&stmt) = b.stmts().get(index) else {
                continue;
            };
            let (code, msg) = match stmt {
                HirStmt::Declare(Declaration::MaxDepth, _) if !portal => (
                    "recursive_component_without_portal",
                    "bounded recursive component has no @portal; use a flat @virtual list for scrolling trees",
                ),
                HirStmt::Declare(Declaration::Output, fields)
                    if wrapped.is_some_and(|c| config(c, fields)) =>
                {
                    (
                        "misplaced_controller_config",
                        "pass controller configuration properties on the wrapped root node instead of declaring an out port",
                    )
                }
                _ => continue,
            };
            self.report.diagnostics.extend(Diagnostic::from_lint(
                self.levels,
                code,
                self.path,
                Some((range.start, range.end)),
                msg,
            ));
        }
    }
    pub(super) fn control(
        &mut self,
        id: NodeId,
        tag: &str,
        p: &Props<'_>,
        cx: &mut layout::Context,
    ) {
        let b = self.b;
        let Some(node) = b.nodes().get(id) else {
            return;
        };
        let get = |name: &str| p.get(name).map(|v| v.1);
        let dot = |name: &str| sema::dot_member_name(b, get(name)?);
        let bool_value = |name: &str| match b.exprs().get(get(name)?)? {
            HirExpr::Literal(Literal::Bool(v)) => Some(*v),
            _ => None,
        };
        let root = sema::component::component_body_block(b)
            .and_then(|block| b.block(block))
            .is_some_and(|s| s.contains(&HirStmt::Node(id)));
        let wrapped = b.stmts().iter().find_map(|s| match *s {
            HirStmt::Wraps(e, _) => Controller::for_tag(&sema::body_path_string(b, e)?),
            _ => None,
        });
        if root
            && wrapped == Some(Controller::SplitPane)
            && (!matches!(tag, "col" | "row" | "flow")
                || bool_value("wrap").unwrap_or(tag == "flow") && dot("wrap") != Some("nowrap"))
        {
            self.lint(id,"incompatible_controller_topology","SplitPane requires a non-wrapping linear root layout (row, col, or flow(wrap: false))");
        }
        if let Some(e) = get("split_scope") {
            let max = states::field(b, e, "max");
            if cx.split
                || matches!(b.exprs().get(e), Some(HirExpr::Record(_)))
                    && (states::field(b, e, "min").is_none()
                        || max.is_none_or(|m| {
                            sema::dot_member_name(b, m) == Some("unbounded")
                                || numeric(b, m).is_some_and(|(_, u)| u == "%")
                        }))
            {
                self.lint(e,"split_scope_unbounded_lead","give the split scope explicit bounds and avoid nesting split scopes on the same layout spine");
            }
            cx.split = true;
        }
        let mut portal = false;

        for s in b.block(node.children).unwrap_or_default() {
            let HirStmt::Attach(h) = *s else { continue };
            let Some(a) = b.attachments().get(h) else {
                continue;
            };
            match a.kind {
                AttachmentKind::Directive(D::Portal) => portal = true,
                AttachmentKind::Directive(D::PortalHost) => cx.portal = true,

                AttachmentKind::ThemeApply(e)
                    if matches!(
                        b.exprs().get(e),
                        Some(HirExpr::Ternary { .. } | HirExpr::Match { .. })
                    ) =>
                {
                    cx.dynamic_theme = Some(h)
                }
                AttachmentKind::Directive(D::Theme)
                    if arg(b, a, "apply").is_some_and(|e| {
                        matches!(
                            b.exprs().get(e),
                            Some(HirExpr::Ternary { .. } | HirExpr::Match { .. })
                        )
                    }) =>
                {
                    cx.dynamic_theme = Some(h)
                }
                _ => {}
            }
        }
        cx.portal |= portal;
        if cx.repeated {
            for (&name, &(_, e)) in p {
                if let Some(h) = cx.dynamic_theme
                    && matches!(
                        name,
                        "w" | "h" | "size" | "pad" | "gap" | "font_size" | "margin"
                    )
                    && matches!(b.exprs().get(e), Some(HirExpr::TokenRef(..)))
                {
                    self.lint(
                        h,
                        "theme_geom_invalidation_hotspot",
                        "a dynamic theme switch reaches geometry tokens in repeated content",
                    );
                }
                if let Some(&HirExpr::Call { callee, args }) = b.exprs().get(e)
                    && let Some(name) = sema::body_path_string(b, callee)
                    && matches!(
                        name.as_str(),
                        "linear_gradient" | "conic_gradient" | "radial_gradient"
                    )
                    && args.get(b.args()).is_some_and(|args| {
                        args.iter().any(|arg| match *arg {
                            HirArg::Value(e) | HirArg::Named(_, e) => !static_gradient_arg(b, e),
                            _ => true,
                        })
                    })
                {
                    self.lint(
                        e,
                        "hot_list_dynamic_gradient",
                        "this repeated gradient requires a dynamic gradient slot per live item",
                    );
                }
            }
        }
        let body = sema::component::node_body_block(b, node)
            .and_then(|inner| b.block(inner))
            .unwrap_or_default();
        let mut dismiss = false;
        let mut children = 0;

        for s in body {
            match *s {
                HirStmt::Node(child) => {
                    if let Some(n) = b.nodes().get(child) {
                        let attached = b
                            .block(n.children)
                            .unwrap_or_default()
                            .iter()
                            .any(|s| matches!(s, HirStmt::Part(_) | HirStmt::Attach(_)));
                        let positioned = [
                            "anchor",
                            "position",
                            "x",
                            "y",
                            "inset",
                            "offset_inline",
                            "offset_block",
                            "display",
                        ]
                        .iter()
                        .any(|k| sema::component::node_prop_expr(b, n, k).is_some());
                        children += usize::from(!attached && !positioned);
                    }
                }
                HirStmt::Control(Control::On(_), block) => {
                    let fields = b.block(block).unwrap_or_default();
                    let name = fields.iter().find_map(|s| match *s {
                        HirStmt::Label(n) => b.text(n),
                        _ => None,
                    });
                    dismiss |= matches!(name, Some("dismiss" | "close" | "open_change"));
                }
                _ => {}
            }
        }
        if root
            && matches!(wrapped, Some(Controller::Button | Controller::HoldButton))
            && children == 0
            && !body.iter().any(|s| matches!(s, HirStmt::Slot(_)))
            && b.params().is_empty()
            && get("a11y_label").is_none()
        {
            self.lint(
                id,
                "icon_only_control_missing_a11y_label",
                "give this control visible text, a11y_label or a labelled_by relation",
            );
        }
        if root
            && matches!(
                wrapped,
                Some(Controller::Overlay | Controller::HoverOverlay | Controller::EdgeOverlay)
            )
            && body_nodes(b, node)
                .into_iter()
                .filter(|&h| b.nodes().get(h).and_then(|n| wire_role(b, n)) == Some("close"))
                .count()
                > 1
        {
            self.lint(
                id,
                "overlay_dismiss_deadlock",
                "multiple close actions can be visible at the same time",
            );
        }
        dismiss |= body_nodes(b, node).iter().any(|&h| {
            b.nodes().get(h).is_some_and(|n| {
                sema::nominal_name(b, n.tag).as_deref() == Some("button")
                    && sema::component::node_body_block(b, n)
                        .and_then(|a| b.block(a))
                        .is_some_and(|s| {
                            s.iter()
                                .any(|s| matches!(s, HirStmt::Control(Control::On(_), _)))
                        })
            })
        });
        if portal
            && !dismiss
            && get("open").is_some()
            && bool_value("open").is_none()
            && !["delegate_dismiss", "delegate_close", "aria_busy"]
                .iter()
                .any(|k| bool_value(k) == Some(true))
        {
            self.lint(
                p["open"].0,
                "overlay_dismiss_deadlock",
                "portal binds read-only open without a dismiss handler or close action",
            );
        }
    }
}
fn static_gradient_arg(b: &BodyHir, e: ExprId) -> bool {
    let mut pending = vec![e];
    while let Some(id) = pending.pop() {
        match b.exprs().get(id) {
            Some(HirExpr::Literal(_) | HirExpr::DotMember { .. }) => {}
            Some(HirExpr::TokenRef(path, ns)) => {
                if *ns == 0
                    && matches!(
                        path.get(b.names())
                            .and_then(|p| p.first())
                            .and_then(|k| b.text(*k)),
                        Some("env" | "view")
                    )
                {
                    return false;
                }
            }
            Some(HirExpr::Group(e) | HirExpr::Unary { expr: e, .. }) => pending.push(*e),
            Some(HirExpr::Tuple(args) | HirExpr::List(args) | HirExpr::Record(args)) => {
                pending.extend(args.get(b.args()).unwrap_or_default().iter().filter_map(
                    |a| match *a {
                        HirArg::Value(v) | HirArg::Named(_, v) => Some(v),
                        _ => None,
                    },
                ))
            }
            _ => return false,
        }
    }
    true
}
