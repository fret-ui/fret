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

const DIRECTIONAL_ICONS: &[&str] = &[
    "arrow_left",
    "arrow_right",
    "chevron_left",
    "chevron_right",
    "chevron_double_left",
    "chevron_double_right",
    "chevrons_left",
    "chevrons_right",
    "undo",
    "redo",
    "arrow_back",
    "arrow_forward",
    "corner_up_left",
    "corner_up_right",
    "external_link",
    "skip_back",
    "skip_forward",
    "reply",
    "indent",
    "outdent",
];

fn match_directional_icon_name(raw: &str) -> Option<&'static str> {
    let trimmed = raw
        .strip_prefix("icon://")
        .unwrap_or(raw)
        .rsplit('/')
        .next()
        .unwrap_or(raw);
    let stem = trimmed.strip_suffix(".svg").unwrap_or(trimmed);
    let normalized = stem.replace('-', "_");
    DIRECTIONAL_ICONS
        .iter()
        .copied()
        .find(|&name| name == normalized)
}

fn directional_icon_in_expr(
    owner: OwnerId,
    b: &BodyHir,
    expr: ExprId,
    resolver: &HirResolver<'_>,
    depth: u8,
) -> Option<&'static str> {
    if depth >= 4 {
        return None;
    }
    for branch in branches(b, expr) {
        let found = match b.exprs().get(branch) {
            Some(&HirExpr::TokenRef(segs, _)) => segs
                .get(b.names())
                .and_then(|names| names.last().copied())
                .and_then(|sym| b.text(sym))
                .and_then(match_directional_icon_name),
            Some(&HirExpr::Path(segs)) => segs
                .get(b.names())
                .and_then(|names| names.last().copied())
                .and_then(|sym| b.text(sym))
                .and_then(match_directional_icon_name)
                .or_else(|| {
                    let path = sema::body_path_string(b, branch)?;
                    let sym = resolver.universe.resolve(owner.file, &path)?;
                    if sym.kind != ItemKind::Const {
                        return None;
                    }
                    let (_, _, const_body) = resolver.universe.body(sym.owner)?;
                    let const_expr = result(const_body, const_body.root().fields)?;
                    directional_icon_in_expr(
                        sym.owner,
                        const_body,
                        const_expr,
                        resolver,
                        depth + 1,
                    )
                }),
            Some(&HirExpr::Field { field, .. }) => {
                b.text(field).and_then(match_directional_icon_name)
            }
            Some(&HirExpr::DotMember { name, .. }) => {
                b.text(name).and_then(match_directional_icon_name)
            }
            Some(&HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) => b
                .text(k)
                .and_then(sema::decode_literal_string)
                .and_then(|s| match_directional_icon_name(&s)),
            Some(&HirExpr::Ident(k)) => {
                let Some(name) = b.text(k) else {
                    continue;
                };
                if let Some(local_expr) = local_or_state_init(b, name) {
                    directional_icon_in_expr(owner, b, local_expr, resolver, depth + 1)
                } else if let Some(sym) = resolver.universe.resolve(owner.file, name)
                    && sym.kind == ItemKind::Const
                    && let Some((_, _, const_body)) = resolver.universe.body(sym.owner)
                    && let Some(const_expr) = result(const_body, const_body.root().fields)
                {
                    directional_icon_in_expr(
                        sym.owner,
                        const_body,
                        const_expr,
                        resolver,
                        depth + 1,
                    )
                } else {
                    None
                }
            }
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

impl Walk<'_> {
    pub(super) fn check_overlay_open_change_bool(&mut self, resolver: &mut HirResolver<'_>) {
        let b = self.b;
        if self.owner.local.kind != ItemKind::Component {
            return;
        }
        if !b
            .params()
            .values()
            .iter()
            .any(|p| b.text(p.name) == Some("open"))
        {
            return;
        }
        let Some(item) = self.snapshot.item_id(self.owner.local) else {
            return;
        };
        for (idx, span) in self.snapshot.source_map().statements(item, b) {
            let Some(&HirStmt::Declare(Declaration::Event, eblock)) = b.stmts().get(idx) else {
                continue;
            };
            let estmts = b.block(eblock).unwrap_or_default();
            let is_open_change = estmts.iter().any(|s| match *s {
                HirStmt::Binder(sym) | HirStmt::Label(sym) => b.text(sym) == Some("open_change"),
                _ => false,
            });
            if !is_open_change {
                continue;
            }
            let has_bool_payload = estmts.iter().any(|s| {
                let HirStmt::Declare(Declaration::Payload, pblock) = *s else {
                    return false;
                };
                let mut payload_types = Vec::new();
                for ps in b.block(pblock).unwrap_or_default() {
                    match *ps {
                        HirStmt::Type(t) => payload_types.push(t),
                        HirStmt::Declare(Declaration::Field, fblock) => {
                            if let Some(t) = b
                                .block(fblock)
                                .unwrap_or_default()
                                .iter()
                                .find_map(|fs| match *fs {
                                    HirStmt::Type(t) => Some(t),
                                    _ => None,
                                })
                            {
                                payload_types.push(t);
                            }
                        }
                        _ => {}
                    }
                }
                let [t] = payload_types.as_slice() else {
                    return false;
                };
                resolver
                    .resolve_hir_type(self.owner, b, *t, &BTreeMap::new())
                    .ok()
                    .and_then(|ty| resolver.types.as_primitive(ty))
                    == Some(sema::types::PrimitiveType::Bool)
            });
            if !has_bool_payload {
                self.report.diagnostics.extend(Diagnostic::from_lint(
                    self.levels,
                    "overlay_open_change_bool",
                    self.path,
                    Some((span.start, span.end)),
                    "declare `event open_change(Bool)` so callers receive the new open state",
                ));
            }
        }
    }

    pub(super) fn check_unitless_length_or_duration_prop(
        &mut self,
        id: Handle<HirParam>,
        p: &HirParam,
        resolver: &mut HirResolver<'_>,
    ) {
        if self.owner.local.kind != ItemKind::Component || !self.public() {
            return;
        }
        let b = self.b;
        let Some(name) = b.text(p.name) else {
            return;
        };
        if name == "line_height" || name.ends_with("_line_height") {
            return;
        }
        let recommended = if name.ends_with("_ms")
            || matches!(name, "delay" | "duration" | "timeout")
            || name.ends_with("_delay")
            || name.ends_with("_duration")
            || name.ends_with("_timeout")
        {
            "Duration"
        } else if matches!(
            name,
            "width" | "height" | "gap" | "margin" | "radius" | "padding" | "offset" | "inset"
        ) || name.ends_with("_width")
            || name.ends_with("_height")
            || name.ends_with("_gap")
            || name.ends_with("_margin")
            || name.ends_with("_radius")
            || name.ends_with("_padding")
            || name.ends_with("_offset")
            || name.ends_with("_inset")
        {
            "Length"
        } else {
            return;
        };
        let Some(t) = p.ty else {
            return;
        };
        let Ok(ty) = resolver.resolve_hir_type(self.owner, b, t, &BTreeMap::new()) else {
            return;
        };
        if matches!(
            resolver.types.as_primitive(resolver.types.strip_option(ty)),
            Some(sema::types::PrimitiveType::Int | sema::types::PrimitiveType::Number)
        ) {
            self.lint(
                id,
                "unitless_length_or_duration_prop",
                &format!(
                    "exported parameter `{name}` should use `{recommended}` instead of a unitless scalar"
                ),
            );
        }
    }

    fn check_directional_icon_mirror_rtl(
        &mut self,
        id: NodeId,
        node: &HirNode,
        resolver: &HirResolver<'_>,
    ) {
        let b = self.b;
        if sema::component::node_prop_expr(b, node, "mirror_rtl").is_some() {
            return;
        }
        let icon_expr = ["glyph", "name", "icon", "src", "path"]
            .into_iter()
            .find_map(|key| sema::component::node_prop_expr(b, node, key))
            .or_else(|| first_arg(b, node));
        let Some(icon_expr) = icon_expr else {
            return;
        };
        if let Some(icon_name) = directional_icon_in_expr(self.owner, b, icon_expr, resolver, 0) {
            self.lint(
                id,
                "directional_icon_requires_mirror_rtl",
                &format!(
                    "directional icon `{icon_name}` omits `mirror_rtl:`; pass explicit `mirror_rtl: true` (or `mirror_rtl: false` if intentionally unmirrored)"
                ),
            );
        }
    }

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

        if matches!(resolved, "Icon" | "NamedIcon" | "icon") {
            self.check_directional_icon_mirror_rtl(id, node, resolver);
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
