//! Parent sizing and accessibility facts propagated through control-flow blocks.
use super::*;
use crate::{LintLevel, lint_facts::builtin_role};
use fret_loader::schema::AuthoringSchema;

#[derive(Default, Clone, Copy)]
pub(super) struct Context {
    pub(super) repeated: bool,
    pub(super) split: bool,
    pub(super) portal: bool,
    pub(super) dynamic_theme: Option<Handle<Attachment>>,
    pub(super) disabled_ink: Option<ExprId>,
    pub(super) role: Option<&'static str>,
    pub(super) interactive: bool,
    pub(super) blocked: bool,
    pub(super) ltr: bool,
    parent: bool,
    inline: bool,
    narrow: bool,
    scroll_ancestor: bool,
    scroll_axis_horizontal: bool,
    scroll: [bool; 2],
    fits: [bool; 2],
}
impl Walk<'_> {
    pub(super) fn layout(
        &mut self,
        id: NodeId,
        tag: &str,
        props: &BTreeMap<&str, (Handle<HirAttr>, ExprId)>,
        parent: Context,
        spread: bool,
        resolver: &mut HirResolver<'_>,
    ) -> Context {
        self.scroll_viewport_padding(tag, props, resolver);
        let b = self.b;
        let get = |k: &str| props.get(k).map(|v| v.1);
        let dot = |k: &str| sema::dot_member_name(b, get(k)?);
        let explicit = dot("role").or_else(|| dot("a11y_role"));
        let role = if dot("a11y") == Some("decorative") {
            None
        } else {
            explicit.or(Some(tag)).and_then(builtin_role)
        };
        let axis = dot("axis");
        let scroll_axis_horizontal = if tag == "scroll_view" {
            matches!(axis, Some("x" | "row"))
        } else {
            parent.scroll_axis_horizontal
        };
        let scroll = if tag == "scroll_view" {
            [matches!(axis, Some("x" | "both")), axis != Some("x")]
        } else {
            [false; 2]
        };
        let sizes = ["w", "h"].map(|k| get(k).or_else(|| get("size")));
        let fits = sizes.map(|v| v.and_then(|e| sema::dot_member_name(b, e)) == Some("fit"));
        let implicit = !spread && !props.contains_key("skin");
        if implicit && parent.scroll_ancestor && tag == "scroll_view" && get("overscroll").is_none()
        {
            self.lint(
                id,
                "nested_scroll_missing_overscroll",
                "set overscroll explicitly on the nested scroll_view",
            );
        }
        if parent.parent && !parent.inline && matches!(get("truncate").and_then(|v|b.exprs().get(v)),Some(HirExpr::Literal(Literal::Bool(true)))) && ["margin","margin_x","margin_start","margin_end","margin_left","margin_right"].into_iter().filter_map(get).any(|e|!matches!(b.exprs().get(e),Some(HirExpr::Literal(Literal::Length(k)|Literal::Int(k))) if b.text(*k).is_some_and(is_identity))){
            self.lint(id,"truncate_with_inline_margin","inline margin reduces the content width available for ellipsis truncation");
        }
        if implicit
            && (0..2).any(|i| {
                scroll.get(i).copied().unwrap_or(false)
                    && (fits.get(i).copied().unwrap_or(false)
                        || sizes.get(i).is_none_or(Option::is_none)
                            && parent.fits.get(i).copied().unwrap_or(false))
            })
        {
            self.lint(
                id,
                "unbounded_scroll_viewport",
                "provide a finite bound on the viewport's scroll axis",
            );
        }
        if implicit
            && matches!(
                tag,
                "col"
                    | "row"
                    | "grid"
                    | "grid_lanes"
                    | "stack"
                    | "box"
                    | "flow"
                    | "frame"
                    | "scroll_view"
            )
            && !matches!(dot("display"), Some("contents" | "none"))
            && (0..2).any(|i| {
                parent.scroll.get(i).copied().unwrap_or(false)
                    && sizes.get(i).is_none_or(Option::is_none)
            })
        {
            self.lint(
                id,
                "shrinkable_scroll_child",
                "give this scroll content container .fit or a definite size on each scroll axis",
            );
        }
        if role.is_some() && parent.role == role {
            self.lint(
                id,
                "redundant_accessible_role",
                "this control repeats the interactive accessibility role of its wrapper",
            );
        }
        if role.is_some()
            && parent.interactive
            && !matches!(dot("hit"), Some("none" | "passthrough"))
        {
            self.lint(
                id,
                "nested_interactive_control",
                "place independent interactive controls beside the ancestor action or focus owner",
            );
        }
        let height = |e: ExprId| {
            let &HirExpr::Literal(Literal::Length(k)) = b.exprs().get(sema::unwrap_group(b, e))?
            else {
                return None;
            };
            let raw = b.text(k)?;
            ["dp", "px", "rem"]
                .into_iter()
                .find_map(|unit| Some((raw.strip_suffix(unit)?.parse::<f32>().ok()?, unit)))
        };
        let limits = [sizes[1], get("max_h")].map(|v| v.and_then(height));
        let narrow = matches!(tag, "row" | "flow" | "button" | "base_button")
            && get("wrap").is_none()
            && limits
                .into_iter()
                .flatten()
                .any(|(v, u)| u == "dp" && v <= 40.);
        if tag=="text" && parent.narrow && implicit && !matches!(get("max_lines").and_then(|e|b.exprs().get(e)),Some(HirExpr::Literal(Literal::Int(k))) if b.text(*k)==Some("1")) && !matches!(get("truncate").and_then(|e|b.exprs().get(e)),Some(HirExpr::Literal(Literal::Bool(true)))) && let Some(node)=b.nodes().get(id) && let Some(args)=sema::component::node_actuals_block(b,node).and_then(|s|b.block(s)) && args.iter().any(|stmt|matches!(stmt,HirStmt::Attr(a) if matches!(b.attrs().get(*a),Some(HirAttr::Property(key,e)) if key.is_none_or(|k|matches!(b.text(k),Some("text"|"content"|"value"))) && !matches!(b.exprs().get(*e),Some(HirExpr::Literal(_)))))){
            self.lint(id,"narrow_single_line_text","give dynamic text in this narrow bar max_lines: 1 or truncate: true");
        }
        if implicit
            && matches!(
                tag,
                "row" | "col" | "box" | "flow" | "frame" | "button" | "base_button"
            )
            && let Some(body) = b
                .nodes()
                .get(id)
                .and_then(|n| sema::component::node_body_block(b, n))
                .and_then(|s| b.block(s))
        {
            let mut text = false;
            let mut unaligned = false;
            let mut count = 0;
            let mut other = false;
            for child in body.iter().filter_map(|s| match s {
                HirStmt::Node(n) => b.nodes().get(*n),
                _ => None,
            }) {
                let name = sema::nominal_name(b, child.tag).unwrap_or_default();
                let keyword =
                    |k| sema::dot_member_name(b, sema::component::node_prop_expr(b, child, k)?);
                if matches!(name.as_str(), "text" | "icon") {
                    count += 1;
                    text |= name == "text";
                    unaligned |= !matches!(
                        keyword("self_align_y").or_else(|| keyword("self_align")),
                        Some("center" | "end")
                    ) && !keyword("anchor")
                        .is_some_and(|v| v.starts_with("center") || v.starts_with("bottom"));
                } else if !matches!(name.as_str(), "spacer" | "divider")
                    && keyword("a11y") != Some("decorative")
                {
                    other = true;
                }
            }
            if text
                && dot("overflow_y").or_else(|| dot("overflow")) == Some("clip")
                && limits.into_iter().flatten().any(|(_, u)| u != "rem")
            {
                self.lint(id,"clipped_fixed_dp_text_container","let the clipped text container grow with accessibility text scale using .fit or a text-relative height");
            }
            if !other
                && unaligned
                && role.is_some()
                && (count == 1 || matches!(tag, "row" | "button" | "base_button"))
                && matches!(
                    dot("align_y").or_else(|| dot("align")),
                    None | Some("start" | "stretch")
                )
                && [sizes[1], get("min_h")]
                    .into_iter()
                    .flatten()
                    .filter_map(height)
                    .any(|(v, u)| if u == "rem" { v > 0. } else { v >= 24. })
            {
                self.lint(
                    id,
                    "unaligned_sized_container",
                    "center the label or icon vertically with align_y: .center",
                );
            }
        }
        if implicit && sizes.iter().enumerate().any(|(index,size)|parent.fits[index] && size.is_some_and(|e|matches!(b.exprs().get(e),Some(HirExpr::Literal(Literal::Length(k))) if b.text(*k).is_some_and(|s|s.ends_with("fr"))) || sema::dot_member_name(b,e)==Some("fill"))) && !props.contains_key("min_w") && !props.contains_key("min_h") && matches!(tag,"row"|"col"|"box"|"frame"|"spacer") && b.nodes().get(id).is_some_and(|n|sema::component::node_body_block(b,n).is_none()){
            self.lint(id,"empty_stretch_in_fit","a stretch child has no minimum or intrinsic sibling size inside this .fit parent");
        }
        Context {
            blocked: parent.blocked || dot("hit") == Some("none"),
            ltr: match dot("direction") {
                Some("ltr") => true,
                Some("rtl") => false,
                _ => parent.ltr,
            },
            repeated: parent.repeated,
            split: parent.split,
            portal: parent.portal,
            dynamic_theme: parent.dynamic_theme,
            disabled_ink: parent.disabled_ink,
            narrow,
            interactive: parent.interactive || role.is_some(),
            parent: true,
            inline: tag == "row",
            role,
            scroll_ancestor: parent.scroll_ancestor || tag == "scroll_view",
            scroll_axis_horizontal,
            scroll,
            fits,
        }
    }
}

impl Walk<'_> {
    fn scroll_viewport_padding(
        &mut self,
        tag: &str,
        props: &BTreeMap<&str, (Handle<HirAttr>, ExprId)>,
        resolver: &mut HirResolver<'_>,
    ) {
        const RULE: &str = "scroll_viewport_padded_outside";
        let scroll_view = matches!(tag, "scroll_view" | "scroll" | "scroll-view");
        if self.levels.effective_level(RULE) == Some(LintLevel::Allow)
            || (!scroll_view && !AuthoringSchema::is_layout_container(tag))
        {
            return;
        }
        let locals = BTreeMap::new();
        let mut fold = |expr| resolver.eval_const_expr(self.owner, self.b, expr, &locals, None);
        let mut scrolls = |axis, default| match props.get(axis).or_else(|| props.get("overflow")) {
            Some(&(_, expr)) => {
                matches!(fold(expr), Some(V::Enum { name, .. }) if matches!(name.as_str(), "scroll" | "auto"))
            }
            None => default,
        };
        let axis = props
            .get("axis")
            .and_then(|&(_, expr)| sema::dot_member_name(self.b, expr));
        let scroll_x = scroll_view && matches!(axis, Some("x" | "row" | "both"));
        let scroll_y = scroll_view && !matches!(axis, Some("x" | "row"));
        if !scrolls("overflow_x", scroll_x) && !scrolls("overflow_y", scroll_y) {
            return;
        }
        let padded = [
            "pad",
            "pad_x",
            "pad_y",
            "pad_top",
            "pad_bottom",
            "pad_start",
            "pad_end",
            "pad_left",
            "pad_right",
        ]
        .into_iter()
        .filter_map(|name| props.get(name))
        .find_map(|&(attr, expr)| match fold(expr) {
            Some(V::Length { value_bits, .. }) => {
                let magnitude = f32::from_bits(value_bits);
                (magnitude.is_finite() && magnitude != 0.0).then_some(attr)
            }
            _ => None,
        });
        if let Some(attr) = padded {
            self.lint(attr, RULE, "move this padding from the scroll viewport to its inner scrolled content container");
        }
    }

    fn positional_projection(&self, e: ExprId, resolver: &HirResolver<'_>) -> bool {
        if !matches!(self.b.exprs().get(e), Some(HirExpr::Field { .. })) {
            return false;
        }
        let Some(elem) = self
            .inputs
            .typed
            .get(&self.owner)
            .and_then(|t| t.expr_type_labels.get(e.index()))
            .and_then(Option::as_deref)
            .and_then(|s| s.strip_prefix("List<"))
            .and_then(|s| s.strip_suffix('>'))
        else {
            return false;
        };
        if elem == "Color" {
            return true;
        }
        let Some(sym) = resolver.universe.resolve(self.owner.file, elem) else {
            return false;
        };
        if sym.kind != ItemKind::Struct {
            return false;
        }
        let Some((_, _, body)) = resolver.universe.body(sym.owner) else {
            return false;
        };
        body.types().values().iter().all(|ty|matches!(ty,HirType::Named{path,..} if matches!(sema::nominal_name(body,*path).as_deref(),Some("Number"|"Color"|"Ratio"|"Length"))))
    }
    pub(super) fn list_loop(&mut self, body: Block, parent: Context, resolver: &HirResolver<'_>) {
        let b = self.b;
        let stmts = b.block(body).unwrap_or_default();
        let index = stmts
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Pattern(p) => match b.patterns().get(p)? {
                    HirPattern::Bind(k) => Some(*k),
                    _ => None,
                },
                _ => None,
            })
            .nth(1);
        let Some(source) = stmts.iter().find_map(|s| match *s {
            HirStmt::Control(Control::Source, src) => b.block(src),
            _ => None,
        }) else {
            return;
        };
        let mut has_attach = false;
        for &stmt in source {
            if let HirStmt::Attach(aid) = stmt {
                has_attach = true;
                if let Some(attach) = b.attachments().get(aid)
                    && attach.kind
                        == AttachmentKind::Directive(fret_syntax::BuiltinDirective::Virtual)
                {
                    for &arg in attach.args.get(b.args()).unwrap_or_default() {
                        if let HirArg::Named(k, e) = arg
                            && let Some(prop) = b.text(k)
                            && matches!(prop, "extent" | "row_extent")
                            && matches!(
                                b.exprs().get(sema::unwrap_group(b, e)),
                                Some(HirExpr::Literal(Literal::Length(sym)))
                                    if b.text(*sym).is_some_and(|s| {
                                        s.ends_with("dp") || s.ends_with("px")
                                    })
                            )
                            && (prop == "row_extent" || !parent.scroll_axis_horizontal)
                        {
                            self.lint(
                                e,
                                "fixed_virtual_row_extent",
                                "use a text-scale-aware virtual row extent",
                            );
                        }
                    }
                }
            }
        }
        if has_attach {
            return;
        }
        let mut exprs = source.iter().filter_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        let Some(iterable) = exprs.next() else { return };
        let Some(expr) = b.exprs().get(sema::unwrap_group(b, iterable)) else {
            return;
        };
        let key = exprs.next();
        let is_index = |e| matches!(b.exprs().get(sema::unwrap_group(b,e)),Some(HirExpr::Ident(k)) if Some(*k)==index);
        if !matches!(expr,HirExpr::List(_)) && !self.positional_projection(iterable,resolver) && key.is_none_or(|e|is_index(e)||matches!(b.exprs().get(e),Some(HirExpr::FmtString(args)) if args.get(b.args()).unwrap_or_default().iter().any(|a|matches!(*a,HirArg::Interpolate(e,_) if is_index(e))))){
            self.lint(key.unwrap_or(iterable),"for_missing_stable_key","key the loop by a stable item identity instead of its position");
        }
        if let Some(k) = key
            && matches!(b.exprs().get(k), Some(HirExpr::Literal(_)))
            && !singleton(b, iterable, 0)
        {
            self.lint(
                k,
                "duplicate_or_shadowed_key",
                "constant loop key collides across iterations",
            );
        }
        if parent.scroll_ancestor
            && let &HirExpr::Ident(sym) = expr
            && let Some(name) = b.text(sym)
            && (b
                .params()
                .values()
                .iter()
                .any(|p| p.name == sym && p.default.is_none())
                && !b.stmts().iter().any(|s| matches!(s, HirStmt::Wraps(..)))
                || resolver
                    .universe
                    .resolve(self.owner.file, name)
                    .is_some_and(|s| s.kind == ItemKind::Extern))
        {
            self.lint(iterable,"unbounded_scroll_for_loop",r#"use @virtual(...) or a virtualized list, tree or grid. For a small bounded list set unbounded_scroll_for_loop = "allow" under [lints] in fret.toml"#);
        }
    }
}

fn singleton(b: &BodyHir, e: ExprId, depth: usize) -> bool {
    if depth >= 8 {
        return false;
    }
    let check = |e| singleton(b, e, depth + 1);
    match b.exprs().get(sema::unwrap_group(b,e)){
        Some(HirExpr::List(list))=>list.len()<=1,
        Some(HirExpr::Ternary{then_expr,else_expr,..})=>check(*then_expr)&&check(*else_expr),
        Some(HirExpr::Ident(sym))=>b.stmts().iter().any(|s|{
            let HirStmt::Declare(Declaration::Let,fields)=*s else{return false};
            let items=b.block(fields).unwrap_or_default();
            items.iter().any(|s|matches!(*s,HirStmt::Pattern(p) if matches!(b.patterns().get(p),Some(HirPattern::Bind(k)) if k==sym))) && items.iter().any(|s|matches!(*s,HirStmt::Expr(v) if check(v)))
        }),
        _=>false
    }
}
