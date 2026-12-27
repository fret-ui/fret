//! Local design, sizing, control and localization checks.
use super::*;
use crate::lint_facts::{builtin_role, conditional_human_copy, human_copy, logical_length};
impl Walk<'_> {
    pub(super) fn public(&self) -> bool {
        self.snapshot
            .item_id(self.owner.local)
            .and_then(|id| self.snapshot.items().items().get(id))
            .is_some_and(|h| h.visibility == Visibility::Public)
    }
    pub(super) fn semantic_choice(
        &mut self,
        id: Handle<HirParam>,
        p: &HirParam,
        r: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let name = b.text(p.name).unwrap_or_default();
        if !self.public() {
            return;
        }
        if matches!(
            name,
            "variant"
                | "tone"
                | "size"
                | "severity"
                | "intent"
                | "placement"
                | "orientation"
                | "activation"
                | "kind"
                | "side"
                | "presentation"
                | "pattern"
                | "appearance"
        ) && let Some(t) = p.ty
            && let Ok(ty) = r.resolve_hir_type(self.owner, b, t, &BTreeMap::new())
            && matches!(
                r.types.as_primitive(r.types.strip_option(ty)),
                Some(sema::types::PrimitiveType::String)
            )
        {
            self.lint(
                id,
                "string_semantic_prop",
                &format!("type the public `{name}` choice with an `export enum`"),
            );
        }
        if let Some(e) = p.default
            && !matches!(
                name,
                "key"
                    | "id"
                    | "path"
                    | "icon"
                    | "url"
                    | "lang"
                    | "font_family"
                    | "visibility"
                    | "content_padding"
                    | "overscroll"
                    | "collision"
                    | "commit"
                    | "mode"
                    | "cue_haptic"
            )
            && !name.ends_with("_key")
            && !name.ends_with("_id")
        {
            self.copy(e, false, false, &mut 256);
        }
    }
    pub(super) fn copy(
        &mut self,
        e: ExprId,
        indirect: bool,
        conditional: bool,
        budget: &mut usize,
    ) {
        let Some(spec) = self
            .inputs
            .scopes
            .get(&self.owner.file)
            .and_then(|scope| self.inputs.specs.get(&scope.package))
        else {
            return;
        };
        if *budget == 0
            || spec.role != PackageRole::Library
            || spec.manifest.as_ref().is_none_or(|m| m.i18n.is_none())
        {
            return;
        }
        *budget -= 1;
        let b = self.b;
        match b.exprs().get(e) {
            Some(&HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) => {
                let Some(s) = b.text(k).and_then(sema::decode_literal_string) else {
                    return;
                };
                if indirect && conditional_human_copy(&s) {
                    self.lint(e,"conditional_builtin_copy","localize this built-in text or accessible label with t(...) or pass it in from the caller");
                }
                if !indirect && self.public() && human_copy(&s) {
                    self.lint(
                        e,
                        "no_hardcoded_builtin_copy",
                        "localize built-in copy with t(...) or require a caller-supplied label",
                    );
                }
            }
            _ if conditional => {
                let u = self.inputs.universe();
                let mut stack = vec![(self.owner, e, indirect, BTreeMap::new())];
                while let Some((owner, e, indirect, params)) = stack.pop() {
                    if *budget == 0 {
                        break;
                    }
                    *budget -= 1;
                    let Some((snap, _, b)) = u.body(owner) else {
                        continue;
                    };
                    for i in branches(b, e) {
                        let indirect = indirect || i != sema::unwrap_group(b, e);
                        match b.exprs().get(i) {
                            Some(&HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k)))
                                if indirect =>
                            {
                                let text = b.text(k).and_then(sema::decode_literal_string);
                                if text.as_deref().is_some_and(conditional_human_copy) {
                                    self.report.diagnostics.extend(Diagnostic::from_lint(
                                        self.levels, "conditional_builtin_copy",u.path(owner.file),
                                        sema::checked_span(snap,owner,i),
                                        "localize this built-in text or accessible label with t(...) or pass it in from the caller",
                                    ));
                                }
                            }
                            Some(&HirExpr::Ident(k)) => {
                                let Some(name) = b.text(k) else { continue };
                                if let Some(e) = local_value(b, name) {
                                    stack.push((owner, e, indirect, params.clone()));
                                } else if let Some(&(caller, arg)) = params.get(name) {
                                    stack.push((caller, arg, indirect, BTreeMap::new()));
                                } else if let Some(sym) = u.resolve(owner.file, name)
                                    && sym.kind == ItemKind::Const
                                    && let Some((_, _, body)) = u.body(sym.owner)
                                    && let Some(e) = result(body, body.root().fields)
                                {
                                    stack.push((sym.owner, e, indirect, BTreeMap::new()));
                                }
                            }
                            Some(&HirExpr::Call { callee, args }) => {
                                let Some(name) = sema::body_path_string(b, callee) else {
                                    continue;
                                };
                                if name == "t" {
                                    continue;
                                }
                                let Some(sym) = u
                                    .resolve(owner.file, &name)
                                    .filter(|s| s.kind == ItemKind::Fn)
                                else {
                                    continue;
                                };
                                let Some((_, _, body)) = u.body(sym.owner) else {
                                    continue;
                                };
                                let Some(e) = result(body, body.root().fields) else {
                                    continue;
                                };
                                let args = args.get(b.args()).unwrap_or_default();
                                let mut bindings = BTreeMap::new();
                                for (pos, p) in body.params().values().iter().enumerate() {
                                    let Some(k) = body.text(p.name) else { continue };
                                    let named = args.iter().find(
                                        |a| matches!(**a,HirArg::Named(n,_) if b.text(n)==Some(k)),
                                    );
                                    if let Some(arg) =
                                        named.or_else(|| args.get(pos)).and_then(arg_value)
                                    {
                                        bindings.insert(k.to_owned(), (owner, arg));
                                    }
                                }
                                stack.push((sym.owner, e, true, bindings));
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    pub(super) fn craft_property(&mut self, key: &str, expr: ExprId) {
        let b = self.b;
        if key == "aria_hidden"
            && matches!(
                b.exprs().get(expr),
                Some(HirExpr::Literal(Literal::Bool(true)))
            )
        {
            self.lint(
                expr,
                "deprecated_aria_hidden_prop",
                "use a11y: .decorative for a statically decorative node",
            );
        }
        if !logical_length(key) {
            return;
        }
        let mut pending = vec![expr];
        while let Some(e) = pending.pop() {
            match b.exprs().get(e) {
                Some(&HirExpr::Literal(Literal::Length(k)))
                    if b.text(k)
                        .and_then(|s| s.strip_suffix("px"))
                        .and_then(|n| n.replace('_', "").parse::<f64>().ok())
                        .is_some_and(|n| n > 2.) =>
                {
                    self.lint(
                        e,
                        "large_px_layout_literal",
                        &format!("use dp, rem, or a layout token for `{key}`"),
                    )
                }
                Some(&HirExpr::Ternary {
                    then_expr,
                    else_expr,
                    ..
                }) => pending.extend([then_expr, else_expr]),
                Some(&HirExpr::Binary { lhs, rhs, .. }) => pending.extend([lhs, rhs]),
                Some(&HirExpr::Unary { expr, .. } | &HirExpr::Group(expr)) => pending.push(expr),
                Some(
                    &HirExpr::Call { args, .. }
                    | &HirExpr::List(args)
                    | &HirExpr::Record(args)
                    | &HirExpr::Tuple(args),
                ) => pending.extend(args.get(b.args()).unwrap_or_default().iter().filter_map(
                    |a| match *a {
                        HirArg::Value(e) | HirArg::Named(_, e) => Some(e),
                        _ => None,
                    },
                )),
                _ => {}
            }
        }
    }
    pub(super) fn craft_node(
        &mut self,
        id: NodeId,
        tag: &str,
        controller: Option<&str>,
        props: &BTreeMap<&str, (Handle<HirAttr>, ExprId)>,
        pointer: bool,
    ) {
        let b = self.b;
        let dot = |name: &str| sema::dot_member_name(b, props.get(name)?.1);
        let size = |key: &str| {
            let &HirExpr::Literal(Literal::Length(k)) = b.exprs().get(props.get(key)?.1)? else {
                return None;
            };
            sema::split_numeric(b.text(k)?)
        };
        let decorative = dot("a11y") == Some("decorative")
            || tag == "icon" && !props.contains_key("a11y") && !props.contains_key("a11y_label");
        let passive = matches!(tag, "icon" | "image")
            && !pointer
            && matches!(dot("hit"), None | Some("auto"));
        let role = dot("role").or(controller).and_then(builtin_role);
        if !passive
            && !matches!(dot("hit"), Some("none" | "passthrough"))
            && (pointer || role.is_some() && !decorative)
            && ["w", "h", "size"].into_iter().any(|key| {
                size(key).is_some_and(|(n, u)| u == "dp" && n.parse::<f64>().is_ok_and(|v| v < 44.))
            })
        {
            self.lint(
                id,
                "small_coarse_touch_target",
                "this interactive target is smaller than 44dp on at least one axis",
            );
        }
        if tag == "tree_view"
            && let Some(&(_, e)) = props.get("row_height")
            && (size("row_height").is_some_and(|(_, u)| matches!(u, "dp" | "px"))
                || matches!(
                    b.exprs().get(e),
                    Some(HirExpr::Literal(Literal::Int(_) | Literal::Float(_)))
                ))
        {
            self.lint(
                e,
                "fixed_virtual_row_extent",
                "use a text-scale-aware tree row height",
            );
        }
        if b.nodes()
            .get(id)
            .is_some_and(|n| super::surfaces::content_count(b, n) > 1)
            && dot("a11y") != Some("decorative")
            && ["role", "a11y_role", "aria_live", "a11y_live"]
                .iter()
                .filter_map(|&k| props.get(k))
                .any(|&(_, e)| {
                    branches(b, e).iter().any(|&i| {
                        matches!(
                            sema::dot_member_name(b, i),
                            Some("status" | "alert" | "polite" | "assertive")
                        )
                    })
                })
            && let Some(&(_, e)) = props.get("a11y_label").or_else(|| props.get("aria_label"))
            && !matches!(b.exprs().get(e), Some(HirExpr::Literal(Literal::Null)))
        {
            self.lint(e,"live_region_label_masks_body","An explicit label can mask the live region body. Use labelled_by for the title and described_by for the description");
        }
    }
}

impl Walk<'_> {
    pub(super) fn component_events(&mut self) {
        let b = self.b;
        if self.owner.local.kind != ItemKind::Component
            || b.stmts().iter().any(|s| matches!(s, HirStmt::Wraps(..)))
        {
            return;
        }
        let Some(item) = self.snapshot.item_id(self.owner.local) else {
            return;
        };
        let target = |block| {
            b.block(block)?.iter().find_map(|s| match *s {
                HirStmt::Binder(k) | HirStmt::Label(k) => b.text(k).map(str::to_owned),
                HirStmt::Expr(e) => sema::body_path_string(b, e),
                _ => None,
            })
        };
        let mut emitted = std::collections::BTreeSet::new();
        let mut events = Vec::new();
        for (idx, span) in self.snapshot.source_map().statements(item, b) {
            let Some(&stmt) = b.stmts().get(idx) else {
                continue;
            };
            match stmt {
                HirStmt::Declare(Declaration::Event, block) => {
                    if let Some(n) = target(block) {
                        events.push((span, n));
                    }
                }
                HirStmt::Control(Control::Emit, block) => {
                    if let Some(n) = target(block) {
                        emitted.insert(n.strip_prefix("self::").unwrap_or(&n).to_owned());
                    }
                }
                _ => {}
            }
        }
        for (span, event) in events {
            if !emitted.contains(&event) {
                self.report.diagnostics.extend(Diagnostic::from_lint(
                    self.levels,
                    "unemitted_component_event",
                    self.path,
                    Some((span.start, span.end)),
                    format!("`{event}` is never emitted by this component"),
                ));
            }
        }
    }
    pub(super) fn exit_track(&mut self, block: Block, resolver: &mut HirResolver<'_>) {
        let b = self.b;
        let mut duration = None;
        let mut offset = Some(0.);
        let mut exit = None;
        for &stmt in b.block(block).unwrap_or_default() {
            let (name, field) = match stmt {
                HirStmt::Motion(Motion::TrackField, field) => {
                    let key = b
                        .block(field)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Modifier(k) => b.text(k),
                            _ => None,
                        });
                    (key, field)
                }
                HirStmt::Motion(Motion::Offset, field) => (Some("offset"), field),
                _ => continue,
            };
            let Some(e) = result(b, field) else { continue };
            let mut measure = || {
                resolver
                    .eval_const_expr(self.owner, b, e, &BTreeMap::new(), None)
                    .and_then(|v| v.as_f64())
            };
            match name {
                Some("phase") if sema::dot_member_name(b, e) == Some("exit") => exit = Some(e),
                Some("duration") => duration = measure(),
                Some("offset") => offset = measure(),
                _ => {}
            }
        }
        if let Some(site) = exit
            && duration.zip(offset).is_some_and(|(d, o)| d + o > 500.)
        {
            self.lint(
                site,
                "exit_snapshot_long_duration",
                "this exit track retains the detached snapshot for more than 500ms",
            );
        }
    }
    pub(super) fn animation(
        &mut self,
        id: Handle<Attachment>,
        a: &Attachment,
        resolver: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let arg = |key: &str| {
            a.args.get(b.args())?.iter().find_map(|v| match *v {
                HirArg::Named(k, e) if b.text(k) == Some(key) => Some(e),
                _ => None,
            })
        };
        if arg("phase").and_then(|e| sema::dot_member_name(b, e)) != Some("exit") {
            return;
        }
        let mut measure = |name: &str, fallback| {
            arg(name).map_or(fallback, |e| {
                resolver
                    .eval_const_expr(self.owner, b, e, &BTreeMap::new(), None)
                    .and_then(|v| v.as_f64())
            })
        };
        let iterations = measure("iterations", Some(1.));
        let delay = measure("delay", Some(0.));
        let duration = measure("duration", None);
        if arg("iterations").and_then(|e| sema::dot_member_name(b, e)) == Some("infinite")
            || duration
                .zip(delay)
                .zip(iterations)
                .is_some_and(|((d, delay), n)| delay + d * n > 500.)
        {
            self.lint(
                id,
                "exit_snapshot_long_duration",
                "this exit animation retains the detached snapshot for more than 500ms",
            );
        }
    }
}
