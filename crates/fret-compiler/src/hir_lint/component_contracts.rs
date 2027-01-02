//! Component contract ratchets for CodeBlock line numbers, TreeView branch expansion handlers,
//! and attached overlay triggers.
use super::layout::Context;
use super::*;

fn eval_bool_prop(
    owner: OwnerId,
    b: &BodyHir,
    expr: ExprId,
    resolver: &mut HirResolver<'_>,
) -> Option<bool> {
    let expr = sema::unwrap_group(b, expr);
    if let Some(HirExpr::Literal(Literal::Bool(v))) = b.exprs().get(expr) {
        return Some(*v);
    }
    match resolver.eval_const_expr(owner, b, expr, &BTreeMap::new(), None) {
        Some(V::Bool(v)) => Some(v),
        _ => None,
    }
}

fn local_or_state_init(b: &BodyHir, name: &str) -> Option<ExprId> {
    local_value(b, name).or_else(|| {
        b.stmts().iter().find_map(|s| match *s {
            HirStmt::Declare(Declaration::State, block) if block_name(b, block) == Some(name) => {
                result(b, block)
            }
            _ => None,
        })
    })
}

fn string_literal_has_newline(
    owner: OwnerId,
    b: &BodyHir,
    expr: ExprId,
    resolver: &HirResolver<'_>,
    depth: u8,
) -> bool {
    if depth >= 4 {
        return false;
    }
    let expr = sema::unwrap_group(b, expr);
    match b.exprs().get(expr) {
        Some(HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) => b
            .text(*k)
            .and_then(sema::decode_literal_string)
            .is_some_and(|s| s.contains(['\r', '\n'])),
        Some(HirExpr::FmtString(args)) => {
            args.get(b.args())
                .unwrap_or_default()
                .iter()
                .any(|arg| match *arg {
                    HirArg::Value(e) => {
                        string_literal_has_newline(owner, b, e, resolver, depth + 1)
                    }
                    _ => false,
                })
        }
        Some(HirExpr::Ident(k)) => {
            let Some(name) = b.text(*k) else {
                return false;
            };
            if let Some(local_expr) = local_or_state_init(b, name) {
                return string_literal_has_newline(owner, b, local_expr, resolver, depth + 1);
            }
            if let Some(sym) = resolver.universe.resolve(owner.file, name)
                && sym.kind == ItemKind::Const
                && let Some((_, _, const_body)) = resolver.universe.body(sym.owner)
                && let Some(const_expr) = result(const_body, const_body.root().fields)
            {
                return string_literal_has_newline(
                    sym.owner,
                    const_body,
                    const_expr,
                    resolver,
                    depth + 1,
                );
            }
            false
        }
        _ => false,
    }
}

fn list_contains_branch_true(
    owner: OwnerId,
    b: &BodyHir,
    expr: ExprId,
    resolver: &mut HirResolver<'_>,
    depth: u8,
) -> bool {
    if depth >= 4 {
        return false;
    }
    let expr = sema::unwrap_group(b, expr);
    match b.exprs().get(expr) {
        Some(HirExpr::List(items)) => items
            .get(b.args())
            .unwrap_or_default()
            .iter()
            .filter_map(arg_value)
            .any(|item_expr| {
                let item_expr = sema::unwrap_group(b, item_expr);
                let Some(HirExpr::Record(fields)) = b.exprs().get(item_expr) else {
                    return false;
                };
                fields
                    .get(b.args())
                    .unwrap_or_default()
                    .iter()
                    .any(|field| {
                        matches!(
                            *field,
                            HirArg::Named(k, v)
                                if b.text(k) == Some("branch")
                                    && eval_bool_prop(owner, b, v, resolver) == Some(true)
                        )
                    })
            }),
        Some(HirExpr::Ident(k)) => {
            let Some(name) = b.text(*k) else {
                return false;
            };
            if let Some(local_expr) = local_or_state_init(b, name) {
                return list_contains_branch_true(owner, b, local_expr, resolver, depth + 1);
            }
            if let Some(sym) = resolver.universe.resolve(owner.file, name)
                && sym.kind == ItemKind::Const
                && let Some((_, _, const_body)) = resolver.universe.body(sym.owner)
                && let Some(const_expr) = result(const_body, const_body.root().fields)
            {
                return list_contains_branch_true(
                    sym.owner,
                    const_body,
                    const_expr,
                    resolver,
                    depth + 1,
                );
            }
            false
        }
        _ => false,
    }
}

fn node_has_event_handler(b: &BodyHir, node: &HirNode, allowed_events: &[&str]) -> bool {
    let mut stack = vec![node.children];
    while let Some(block) = stack.pop() {
        for &stmt in b.block(block).unwrap_or_default() {
            match stmt {
                HirStmt::Control(Control::On(_), on_block) => {
                    if block_name(b, on_block).is_some_and(|ev| allowed_events.contains(&ev)) {
                        return true;
                    }
                }
                HirStmt::Control(
                    Control::Scope
                    | Control::If
                    | Control::IfLet
                    | Control::Else
                    | Control::Match
                    | Control::Arm,
                    inner,
                ) => stack.push(inner),
                _ => {}
            }
        }
    }
    false
}

fn resolved_component_name(
    owner: OwnerId,
    b: &BodyHir,
    node: &HirNode,
    resolver: &HirResolver<'_>,
) -> Option<String> {
    let raw = sema::nominal_name(b, node.tag)?;
    if let Some(sym) = resolver.universe.resolve(owner.file, &raw)
        && let Some(contract) = resolver.universe.component_contract(sym.owner)
    {
        return Some(contract.name.clone());
    }
    raw.rsplit("::")
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl Walk<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn component_call_contracts(
        &mut self,
        id: NodeId,
        tag: &str,
        node: &HirNode,
        callee: Option<&sema::ComponentContract>,
        is_root: bool,
        click: bool,
        parent: Context,
        context: &mut Context,
        resolver: &mut HirResolver<'_>,
    ) {
        if click {
            self.check_click_on_headless_control(id, tag, node, is_root);
        }

        self.update_overlay_auto_open_context(node, context, resolver);

        let resolved = callee
            .map(|c| c.name.as_str())
            .or_else(|| tag.rsplit("::").next())
            .unwrap_or(tag);

        if resolved == "CodeBlock" {
            self.check_code_block_multiline_line_numbers(id, node, resolver);
        }

        if resolved == "TreeView" {
            self.check_tree_view_branch_expand_handler(id, node, resolver);
        }

        if resolved.ends_with("Trigger")
            && !matches!(
                resolved,
                "TooltipTrigger" | "HoverCardTrigger" | "ContextMenuTrigger"
            )
            && !parent.overlay_auto_opens
        {
            self.check_attached_trigger_activate(resolved, node, resolver);
        }
    }

    fn update_overlay_auto_open_context(
        &mut self,
        node: &HirNode,
        context: &mut Context,
        resolver: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let mut two_way_open = false;
        let mut one_way_open = false;
        let mut delegates_open = false;
        for &top in b.block(node.children).unwrap_or_default() {
            let slice = match top {
                HirStmt::Control(Control::Actuals | Control::Scope, inner) => {
                    b.block(inner).unwrap_or_default()
                }
                _ => std::slice::from_ref(&top),
            };
            for &stmt in slice {
                let HirStmt::Attr(attr) = stmt else {
                    continue;
                };
                match b.attrs().get(attr) {
                    Some(&HirAttr::Binding(k, _, _)) if b.text(k) == Some("open") => {
                        two_way_open = true;
                    }
                    Some(&HirAttr::Property(Some(k), e)) => match b.text(k) {
                        Some("open") => one_way_open = true,
                        Some("request_open") | Some("delegate_open")
                            if eval_bool_prop(self.owner, b, e, resolver) == Some(true) =>
                        {
                            delegates_open = true;
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
        if delegates_open || one_way_open {
            context.overlay_auto_opens = false;
        } else if two_way_open {
            context.overlay_auto_opens = true;
        }
    }

    fn check_click_on_headless_control(
        &mut self,
        id: NodeId,
        tag: &str,
        node: &HirNode,
        is_root: bool,
    ) {
        let ctrl = if is_root {
            match self.wrapped_controller {
                Some(RootController::Native(c)) => Some(c),
                _ => Controller::for_tag(tag),
            }
        } else {
            Controller::for_tag(tag)
        };
        let Some(ctrl) = ctrl else {
            return;
        };
        // Inspect `@wire(...)` and two-way bindings on this node so we match
        // `fret-base`'s exact runtime keyboard activation contracts:
        // - `Toggle`/`Switch`/`Checkbox` with two-way `value <=>` / `checked <=>` commits
        //   via `SetPath` and synthesizes `click` on keyboard Space/Enter.
        // - Standalone `wraps headless::Button` on a non-`button` container without
        //   `@wire(headless::Button::Trigger)` binds Space/Enter directly to `click`.
        // - Buttons wired to `@wire(*::Close)` intentionally use `on click` so
        //   `layers::projection` recognizes the delegated close route.
        let b = self.b;
        let mut has_two_way_toggle_value = false;
        let mut wired_button_trigger = false;
        let mut wired_overlay_close = false;
        for &top in b.block(node.children).unwrap_or_default() {
            let slice = match top {
                HirStmt::Control(Control::Actuals | Control::Scope, inner) => {
                    b.block(inner).unwrap_or_default()
                }
                _ => std::slice::from_ref(&top),
            };
            for &stmt in slice {
                match stmt {
                    HirStmt::Attr(attr) => {
                        if let Some(&HirAttr::Binding(k, _, _)) = b.attrs().get(attr)
                            && matches!(b.text(k), Some("value" | "checked"))
                        {
                            has_two_way_toggle_value = true;
                        }
                    }
                    HirStmt::Attach(att) => {
                        if let Some(a) = b.attachments().get(att)
                            && a.kind
                                == AttachmentKind::Directive(fret_syntax::BuiltinDirective::Wire)
                        {
                            for &arg in a.args.get(b.args()).unwrap_or_default() {
                                if let Some(expr) = arg_value(&arg)
                                    && let Some(path) = sema::body_path_string(b, expr)
                                {
                                    if path.ends_with("::Button::Trigger") {
                                        wired_button_trigger = true;
                                    }
                                    if path.ends_with("::Close") {
                                        wired_overlay_close = true;
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let (kind, preferred) = match ctrl {
            Controller::Button => {
                if wired_overlay_close
                    || (!matches!(tag, "base_button" | "headless::Button") && !wired_button_trigger)
                {
                    return;
                }
                ("headless::Button", "press")
            }
            Controller::Toggle => {
                if has_two_way_toggle_value {
                    return;
                }
                ("headless::Toggle", "change")
            }
            Controller::Switch => {
                if has_two_way_toggle_value {
                    return;
                }
                ("headless::Switch", "change")
            }
            Controller::Checkbox => {
                if has_two_way_toggle_value {
                    return;
                }
                ("headless::Checkbox", "change")
            }
            _ => return,
        };
        if !node_has_event_handler(self.b, node, &[preferred]) {
            self.lint(
                id,
                "click_on_headless_control",
                &format!(
                    "`{kind}` handles raw `on click` without `on {preferred}`; keyboard Space/Enter activation will not trigger"
                ),
            );
        }
    }

    fn check_code_block_multiline_line_numbers(
        &mut self,
        id: NodeId,
        node: &HirNode,
        resolver: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        if sema::component::node_prop_expr(b, node, "lines").is_some() {
            return;
        }
        let Some(show_expr) = sema::component::node_prop_expr(b, node, "show_line_numbers") else {
            return;
        };
        if eval_bool_prop(self.owner, b, show_expr, resolver) != Some(true) {
            return;
        }
        let Some(code_expr) = sema::component::node_prop_expr(b, node, "code") else {
            return;
        };
        if string_literal_has_newline(self.owner, b, code_expr, resolver, 0) {
            self.lint(
                id,
                "code_block_multiline_line_numbers",
                "multiline `code` with `show_line_numbers: true` renders as a single numbered row; pass `lines: List<CodeLine>` for per-line numbering",
            );
        }
    }

    fn check_tree_view_branch_expand_handler(
        &mut self,
        id: NodeId,
        node: &HirNode,
        resolver: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let Some(items_expr) = sema::component::node_prop_expr(b, node, "items") else {
            return;
        };
        if !list_contains_branch_true(self.owner, b, items_expr, resolver, 0) {
            return;
        }
        if !node_has_event_handler(b, node, &["toggle_expand"]) {
            self.lint(
                id,
                "tree_view_branch_missing_expand_handler",
                "TreeView `items` contains `branch: true` rows without an `on toggle_expand` handler; branch disclosure chevrons will not expand or collapse",
            );
        }
    }

    fn check_attached_trigger_activate(
        &mut self,
        trigger_name: &str,
        node: &HirNode,
        resolver: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let Some(attached_expr) = sema::component::node_prop_expr(b, node, "attached") else {
            return;
        };
        if eval_bool_prop(self.owner, b, attached_expr, resolver) != Some(true) {
            return;
        }
        for child_id in body_nodes(b, node) {
            let Some(child) = b.nodes().get(child_id) else {
                continue;
            };
            let child_name = resolved_component_name(self.owner, b, child, resolver);
            if !matches!(child_name.as_deref(), Some("Button" | "IconButton")) {
                continue;
            }
            if sema::component::node_prop_expr(b, child, "disabled")
                .is_some_and(|e| eval_bool_prop(self.owner, b, e, resolver) == Some(true))
            {
                continue;
            }
            if !node_has_event_handler(b, child, &["activate", "press", "click"]) {
                self.lint(
                    child_id,
                    "attached_trigger_missing_activate",
                    &format!(
                        "`{trigger_name}(attached: true)` delegates activation to its child button; add an `on activate` handler so clicking opens the overlay"
                    ),
                );
            }
        }
    }
}
