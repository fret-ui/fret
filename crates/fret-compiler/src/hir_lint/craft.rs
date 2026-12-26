//! Local design, sizing, control and localization checks.
use super::*;
use crate::lint_facts::{builtin_role, conditional_human_copy, human_copy, logical_length};
impl Walk<'_> {
    fn public(&self) -> bool {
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
            Some(&HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            }) if conditional => {
                self.copy(then_expr, true, true, budget);
                self.copy(else_expr, true, true, budget);
            }
            Some(&HirExpr::Match { arms, .. }) if conditional => {
                for stmt in b.block(arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(a) = *stmt
                        && let Some(HirStmt::Expr(e)) = b.block(a).unwrap_or_default().last()
                    {
                        self.copy(*e, true, true, budget);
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
        (children, has_slot, spread, nested): (usize, bool, bool, bool),
    ) {
        let b = self.b;
        let dot = |name: &str| sema::dot_member_name(b, props.get(name)?.1);
        let size = |key: &str| {
            let &HirExpr::Literal(Literal::Length(k)) = b.exprs().get(props.get(key)?.1)? else {
                return None;
            };
            sema::split_numeric(b.text(k)?)
        };
        let icon_button =
            tag == "button" && children == 0 && !props.contains_key("label") && !has_slot;
        if icon_button
            && !nested
            && !spread
            && ![
                "a11y_label",
                "labelled_by",
                "aria_label",
                "aria_labelled_by",
                "a11y_labelled_by",
            ]
            .iter()
            .any(|n| props.contains_key(n))
        {
            self.lint(
                id,
                "icon_only_control_missing_a11y_label",
                "give this control visible text, a11y_label or a labelled_by relation",
            );
        }
        let role = dot("role").or(controller).and_then(builtin_role);
        if !matches!(dot("hit"), Some("none" | "passthrough"))
            && (pointer || role.is_some() && dot("a11y") != Some("decorative"))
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
        if icon_button
            && !props.contains_key("size")
            && props.contains_key("w") != props.contains_key("h")
        {
            self.lint(
                id,
                "non_square_icon_button",
                "set both w and h on an icon button or inherit both dimensions",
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
        if children > 1
            && dot("a11y") != Some("decorative")
            && (matches!(
                dot("role").or_else(|| dot("a11y_role")),
                Some("alert" | "status")
            ) || matches!(
                dot("aria_live").or_else(|| dot("a11y_live")),
                Some("polite" | "assertive")
            ))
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
            match b.stmts()[idx] {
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
