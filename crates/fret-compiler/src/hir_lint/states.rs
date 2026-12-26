//! Local guards and cascade order over lowered properties.
use super::*;
use fret_syntax::BuiltinDirective as D;

pub(super) fn field(b: &BodyHir, e: ExprId, name: &str) -> Option<ExprId> {
    let HirExpr::Record(args) = b.exprs().get(sema::unwrap_group(b, e))? else {
        return None;
    };
    args.get(b.args())?.iter().find_map(|a| match *a {
        HirArg::Named(k, e) if b.text(k) == Some(name) => Some(e),
        _ => None,
    })
}
fn fixed(b: &BodyHir, e: ExprId) -> bool {
    matches!(b.exprs().get(e),Some(&HirExpr::Literal(Literal::Length(k))) if b.text(k).is_some_and(|s|s.ends_with("dp")||s.ends_with("rem")||s.ends_with("px")))
}
fn key<'b>(b: &'b BodyHir, k: &'b str, e: ExprId) -> &'b str {
    if k == "border" && field(b, e, "color").is_some() {
        "border_color"
    } else {
        k
    }
}
impl Walk<'_> {
    pub(super) fn node_contract(
        &mut self,
        id: NodeId,
        tag: &str,
        node: &HirNode,
        props: &BTreeMap<&str, (Handle<HirAttr>, ExprId)>,
        r: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let dot = |k: &str| sema::dot_member_name(b, props.get(k)?.1);
        let role = dot("role")
            .or_else(|| dot("a11y_role"))
            .or_else(|| dot("layer"));
        let anchor=b.block(node.children).unwrap_or_default().iter().any(|s|matches!(s,HirStmt::Attach(a) if b.attachments().get(*a).is_some_and(|v|v.kind==AttachmentKind::Directive(D::AnchorTo))));
        let popup = anchor
            || matches!(
                tag,
                "popup" | "popover" | "dialog" | "Popup" | "Popover" | "Dialog"
            )
            || matches!(role, Some("dialog" | "alertdialog" | "popover" | "popup"));
        if let Some(&(_, w)) = props.get("w").or_else(|| props.get("size"))
            && fixed(b, w)
            && (popup || matches!(role, Some("listbox" | "menu")))
        {
            self.lint(
                w,
                if popup {
                    "unbounded_popup_width"
                } else {
                    "unbounded_popup_content_width"
                },
                "bound the popup with w: clamp(0dp, preferred, 100vw)",
            );
        }
        if let Some(sym) = r.universe.resolve(self.owner.file, tag)
            && sym.name == "Icon"
            && let Some((_, _, callee)) = r.universe.body(sym.owner)
            && let Some(index) = callee.params().values().iter().position(|p| {
                callee.text(p.name) == Some("color")
                    && p.default.is_some_and(|e| {
                        !matches!(callee.exprs().get(e), Some(HirExpr::Literal(Literal::Null)))
                    })
            })
        {
            let mut positional = 0;
            let has = b.block(node.children).unwrap_or_default().iter().any(|s| {
                let HirStmt::Control(Control::Actuals, args) = *s else {
                    return false;
                };
                b.block(args).unwrap_or_default().iter().any(|s| {
                    let HirStmt::Attr(a) = *s else { return false };
                    match b.attrs().get(a) {
                        Some(HirAttr::Property(Some(k), _)) => b.text(*k) == Some("color"),
                        Some(HirAttr::Property(None, _)) => {
                            positional += 1;
                            positional == index + 1
                        }
                        _ => false,
                    }
                })
            });
            if !has {
                self.lint(id,"implicit_icon_color","Icon omits `color:` and falls back to its fixed default; pass an explicit token `color:` or `color: null` to inherit");
            }
        }
        if tag == "icon" {
            self.mirrored_icon(
                id,
                node,
                r,
                props.get("skin").map(|v| v.1),
                props.get("mirror_rtl").map(|v| v.1),
            );
        }
        if matches!(
            tag,
            "row"
                | "col"
                | "frame"
                | "stack"
                | "flow"
                | "grid"
                | "grid_lanes"
                | "box"
                | "text"
                | "icon"
        ) && !b.stmts().iter().any(|s| matches!(s, HirStmt::Wraps(..)))
            && let Some(item) = self.snapshot.item_id(self.owner.local)
        {
            for stmt in b.block(node.children).unwrap_or_default() {
                let HirStmt::Control(Control::Scope, scope) = *stmt else {
                    continue;
                };
                for stmt in b.block(scope).unwrap_or_default() {
                    if let HirStmt::Control(Control::On(_), block) = *stmt
                        && b.block(block)
                            .unwrap_or_default()
                            .iter()
                            .any(|s| matches!(s,HirStmt::Label(k) if b.text(*k)==Some("press")))
                        && let Some((_, on)) = self
                            .snapshot
                            .source_map()
                            .statements(item, b)
                            .find(|(i, _)| std::ptr::eq(&b.stmts()[*i], stmt))
                        && let Some(span) = self
                            .snapshot
                            .source_map()
                            .anchors(item, Anchor::Key)
                            .find(|key| key.start >= on.start && key.end <= on.end)
                    {
                        self.report.diagnostics.extend(Diagnostic::from_lint(self.levels,"dead_press_on_primitive",self.path,Some((span.start,span.end)),format!("`{tag}` does not emit press. Use `on click` or wrap headless::Button or headless::HoldButton")));
                    }
                }
            }
        }
    }
    pub(super) fn state_rules(&mut self, root: Block, icon: bool) {
        let b = self.b;
        let mut work = vec![(root, Vec::<String>::new())];
        let mut props = Vec::new();
        let mut transitions = Vec::new();
        while let Some((block, guards)) = work.pop() {
            let guard = (!guards.is_empty()).then(|| guards.join("&&"));
            for s in b.block(block).unwrap_or_default().iter().rev() {
                match *s {
                    HirStmt::Control(Control::Actuals | Control::Scope, inner) => {
                        work.push((inner, guards.clone()))
                    }
                    HirStmt::Attach(id) => {
                        if let Some(a) = b.attachments().get(id)
                            && a.kind == AttachmentKind::Directive(D::Transition)
                        {
                            let mut bg = false;
                            let mut positive = false;
                            for arg in a.args.get(b.args()).unwrap_or_default() {
                                if let HirArg::Named(k, e) = *arg {
                                    match b.text(k) {
                                        Some("prop") => {
                                            bg = sema::dot_member_name(b, e) == Some("bg")
                                        }
                                        Some("duration") => {
                                            positive = matches!(b.exprs().get(e),Some(HirExpr::Literal(Literal::Length(k))) if b.text(*k).is_some_and(|s|!is_identity(s)))
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            if bg && positive {
                                transitions.push(id);
                            }
                        }
                    }
                    HirStmt::Skin(id) => {
                        if let Some(s) = b.skins().get(id) {
                            work.push((s.effects, guards.clone()));
                        }
                    }
                    HirStmt::Rule(id) => {
                        if let Some(rule) = b.rules().get(id) {
                            let mut nested = guards.clone();
                            nested.push(sema::dot_member_name(b, rule.condition).map_or_else(
                                || format!("expr:{}", rule.condition.index()),
                                str::to_owned,
                            ));
                            work.push((rule.effects, nested));
                        }
                    }
                    HirStmt::Attr(id) => {
                        if let Some(&HirAttr::Property(Some(k), e)) = b.attrs().get(id) {
                            props.push((id, b.text(k).unwrap_or_default(), e, guard.clone()));
                        }
                    }
                    _ => {}
                }
            }
        }
        if props.iter().any(|(_, key, _, g)| {
            *key == "bg"
                && g.is_some()
                && props
                    .iter()
                    .any(|(_, name, _, guard)| *name == "color" && guard == g)
        }) && let Some(&transition) = transitions.first()
        {
            self.lint(transition,"desynced_bg_color_transition","this non-zero `.bg` transition lags behind a simultaneous conditional `bg` and `color` change; remove the `.bg` transition or override it unconditionally to `0ms` so background and foreground switch on the same frame");
        }
        props.sort_by_key(|(id, ..)| id.index());
        for (i, item) in props.iter().enumerate() {
            let (id, k, e) = (item.0, item.1, item.2);
            let Some(g) = item.3.as_deref() else { continue };
            let member = |name: &str| {
                if k == "border" {
                    field(b, e, name)
                } else if k.strip_prefix("border_") == Some(name) {
                    Some(e)
                } else {
                    None
                }
            };
            let state = g.rsplit("&&").next().unwrap_or(g);
            if state == "disabled"
                && !guards_are_high_contrast(g)
                && member("style").and_then(|v| sema::dot_member_name(b, v)) == Some("dashed")
            {
                self.lint(
                    id,
                    "non_hc_disabled_dashed_border",
                    "guard the disabled dashed border with `when .high_contrast`",
                );
            }
            if icon
                && state == "rtl"
                && k == "transform"
                && field(b, e, "scale_x").is_some_and(|v| {
                    matches!(
                        b.exprs().get(v),
                        Some(HirExpr::Unary {
                            op: UnaryOp::Negate,
                            ..
                        })
                    )
                })
            {
                self.lint(
                    id,
                    "manual_rtl_scale_flip_on_icon",
                    "use mirror_rtl: true on the icon",
                );
            }
            if !matches!(
                state,
                "pressed"
                    | "checked"
                    | "disabled"
                    | "selected"
                    | "hover"
                    | "focus_visible"
                    | "focused"
                    | "active"
                    | "invalid"
            ) {
                continue;
            }
            if let Some(w) = member("width")
                && let Some(HirExpr::Literal(Literal::Length(n))) = b.exprs().get(w)
                && b.text(*n).is_some_and(|s| !is_identity(s))
                && !props.iter().any(|(_, k, _, g)| {
                    g.is_none() && matches!(*k, "border" | "border_width" | "skin")
                })
            {
                self.lint(id,"state_border_width_shift","changing border width shifts layout. Reserve the width at rest and vary border_color or use an outline");
            }
            if member("color").is_some()
                && props.iter().any(|(_, k, e, g)| {
                    g.is_none()
                        && *k == "border_gradient"
                        && matches!(b.exprs().get(*e), Some(HirExpr::Call { .. }))
                })
                && !props
                    .iter()
                    .any(|(_, k, _, state)| *k == "border_gradient" && state.as_deref() == Some(g))
            {
                self.lint(id,"border_color_masked_by_gradient","the resting border_gradient takes precedence over this state border color. Clear it with border_gradient: null or supply a state gradient");
            }
            let paint = key(b, k, e);
            if !matches!(paint, "bg" | "color" | "border_color" | "gradient") {
                continue;
            }
            for previous in props.get(..i).unwrap_or_default() {
                let (_, prev, v, prior) = previous;
                if key(b, prev, *v) != paint {
                    continue;
                }
                let code = match (prior.as_deref(), state) {
                    (Some("selected" | "checked"), "hover")
                    | (Some("hover"), "selected" | "checked") => "hover_overrides_selection_state",
                    (Some("pressed"), "selected" | "checked") => "pressed_shadowed_by_selection",
                    (Some("pressed"), "hover" | "focus_visible" | "focused" | "active")
                        if k == "bg" =>
                    {
                        self.lint(id,"pressed_shadowed_by_state","this background masks pressed feedback. Add `&& !.pressed` or restore the pressed background after this rule");
                        break;
                    }
                    _ => continue,
                };
                self.lint(id,code,&format!("`{k}` masks earlier feedback. Add an intersection rule after both states or exclude the overlapping state"));
                break;
            }
        }
    }
}

fn guards_are_high_contrast(guard: &str) -> bool {
    guard.split("&&").any(|state| state == "high_contrast")
}
