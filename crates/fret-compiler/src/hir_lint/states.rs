//! Local guards and cascade order over lowered properties.
use super::*;

pub(super) fn field(b: &BodyHir, e: ExprId, name: &str) -> Option<ExprId> {
    let HirExpr::Record(args) = b.exprs().get(sema::unwrap_group(b, e))? else {
        return None;
    };
    args.get(b.args())?.iter().find_map(|a| match *a {
        HirArg::Named(k, e) if b.text(k) == Some(name) => Some(e),
        _ => None,
    })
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
        let button_root = matches!(
            self.wrapped_controller,
            Some(RootController::Native(
                Controller::Button | Controller::HoldButton
            ))
        ) && is_root(b, id);
        let wired_button_trigger = sema::component::structure::node_wire(b, node).is_some_and(
            |wire| {
                matches!(
                    wire.controller_spec().map(|c| c.name),
                    Some("Button" | "HoldButton")
                ) && wire.spec().is_some_and(|r| r.name == "trigger")
            },
        );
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
                | "button"
        ) && !(button_root || wired_button_trigger)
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
                            .find(|(i, _)| b.stmts().get(*i).is_some_and(|s| std::ptr::eq(s, stmt)))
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

    pub(super) fn state_rules(&mut self, s: &Styles<'_>, icon: bool) {
        for (i, &p) in s.props.iter().enumerate() {
            let g = p.mask;
            let k = p.key;
            let v = p.val;
            let emit = |this: &mut Self, code: &str, msg: &str| {
                if v.owner == this.owner {
                    this.lint(p.id, code, msg)
                } else if let Some(snap) = this.inputs.snapshots.get(&v.owner.file) {
                    let span = sema::checked_span(snap, v.owner, p.id);
                    let path = this
                        .inputs
                        .paths
                        .get(&v.owner.file)
                        .map_or(this.path, String::as_str);
                    if let Some(host) = sema::owner_span(snap, v.owner)
                        && matches!(
                            code,
                            "hover_overrides_selection_state"
                                | "pressed_shadowed_by_selection"
                                | "pressed_shadowed_by_state"
                                | "border_color_masked_by_gradient"
                        )
                    {
                        this.order
                            .insert((path.to_owned(), code.to_owned(), span), host);
                    }
                    this.report.diagnostics.extend(Diagnostic::from_lint(
                        this.levels,
                        code,
                        path,
                        span,
                        msg,
                    ));
                }
            };
            if icon
                && s.requires(g, ".rtl")
                && (if k == "transform" {
                    field(v.b, v.e, "scale_x")
                } else {
                    (k == "scale_x").then_some(v.e)
                })
                .and_then(|e| numeric(v.b, e))
                .is_some_and(|(n, _)| n < 0.)
            {
                emit(
                    self,
                    "manual_rtl_scale_flip_on_icon",
                    "use mirror_rtl: true on the icon",
                );
            }
            if let Some(style) = member(p, "style")
                && style.dot() == Some("dashed")
                && s.requires(g, ".disabled")
                && !s.requires(g, ".high_contrast")
            {
                emit(
                    self,
                    "non_hc_disabled_dashed_border",
                    "guard the disabled dashed border with `when .high_contrast`",
                );
            }
            if let Some(width) = member(p, "width")
                && s.state_change(g)
            {
                let rest = s.props.iter().take(i).rev().find_map(|&prev| {
                    (!s.state_change(prev.mask)
                        && g & !prev.mask == 0
                        && edges(prev.key) & edges(k) != 0)
                        .then(|| member(prev, "width"))
                        .flatten()
                });
                if width.variants().any(|x| {
                    x.number().is_some_and(|(n, u)| {
                        rest.and_then(Value::number)
                            .map_or(n != 0., |r| r != (n, u))
                    })
                }) {
                    emit(
                        self,
                        "state_border_width_shift",
                        "changing border width shifts layout. Reserve the width at rest and vary border_color or use an outline",
                    );
                }
            }
            let border = member(p, "color").is_some();
            if border {
                let mut remaining = [g; 4];
                let mut visible = false;
                for &other in s.props.iter().rev() {
                    if let Some(w) = member(other, "width") {
                        for (j, mask) in remaining.iter_mut().enumerate() {
                            if edges(k) & edges(other.key) & (1 << j) != 0 {
                                visible |= *mask & other.mask != 0
                                    && w.number().is_none_or(|(n, _)| n > 0.);
                                *mask &= !other.mask;
                            }
                        }
                    }
                }
                if !visible {
                    emit(
                        self,
                        "border_color_without_border_width",
                        "this border color has no visible width. Reserve a non-zero border width at rest or remove the color",
                    );
                }
                if g != u64::MAX
                    && !s.props.iter().skip(i + 1).any(|q| {
                        member(*q, "color").is_some() && q.mask != u64::MAX && q.mask & g != 0
                    })
                    && s.get("border_gradient")
                        .is_some_and(|v| matches!(v.b.exprs().get(v.e), Some(HirExpr::Call { .. })))
                    && s.props
                        .iter()
                        .filter(|q| q.key == "border_gradient" && q.mask != u64::MAX)
                        .fold(g, |m, q| m & !q.mask)
                        != 0
                {
                    emit(
                        self,
                        "border_color_masked_by_gradient",
                        "the resting border_gradient takes precedence over this state border color. Clear it with border_gradient: null or supply a state gradient",
                    );
                }
            }
            if g == u64::MAX || !border && !matches!(k, "bg" | "color" | "gradient") {
                continue;
            }
            let compatible = |q: Prop<'_>| {
                if border {
                    member(q, "color").is_some() && edges(k) & edges(q.key) != 0
                } else {
                    k == q.key
                }
            };
            let selected = |m| m & !(s.mask(".selected") | s.mask(".checked")) == 0;
            for &q in s.props.iter().take(i) {
                // An earlier authored preference override winning by tier is
                // intentional. Shadowing diagnostics concern later assignments.
                if q.order > p.order || !compatible(q) || g & q.mask == 0 || q.mask == u64::MAX {
                    continue;
                }
                let mut uncovered = g & q.mask;
                for &next in s.props.iter().skip(i + 1) {
                    if compatible(next)
                        && (!border
                            || edges(next.key) & edges(k) & edges(q.key) == edges(k) & edges(q.key))
                    {
                        uncovered &= !next.mask
                    }
                }
                if uncovered == 0 {
                    continue;
                }
                fn paint(p: Prop<'_>) -> Value<'_> {
                    member(p, "color").unwrap_or(p.val)
                }
                if paint(p).same(paint(q)) {
                    continue;
                }
                let selection =
                    selected(g) && !s.requires(g, ".hover") && !s.requires(g, ".pressed");
                let code = if selected(q.mask)
                    && !s.requires(q.mask, ".hover")
                    && s.requires(g, ".hover")
                    && !selected(g)
                    || s.requires(q.mask, ".hover")
                        && !selected(q.mask)
                        && !s.requires(q.mask, ".pressed")
                        && selection
                {
                    "hover_overrides_selection_state"
                } else if s.requires(q.mask, ".pressed") && !s.requires(g, ".pressed") {
                    if selection {
                        "pressed_shadowed_by_selection"
                    } else if k == "bg"
                        && (!s.skinned || s.visual(g))
                        && !(v.literal().is_some() && v.literal() == q.val.literal())
                    {
                        emit(
                            self,
                            "pressed_shadowed_by_state",
                            "this background masks pressed feedback. Add `&& !.pressed` or restore the pressed background after this rule",
                        );
                        continue;
                    } else {
                        continue;
                    }
                } else {
                    continue;
                };
                emit(
                    self,
                    code,
                    &format!(
                        "`{k}` masks earlier feedback. Add an intersection rule after both states or exclude the overlapping state"
                    ),
                );
            }
        }
        if let Some((owner, h, live)) = s.transition
            && live != 0
            && s.get("a11y").and_then(Value::dot) != Some("decorative")
            && desynced(s)
            && let Some(snap) = self.inputs.snapshots.get(&owner.file)
        {
            let path = self
                .inputs
                .paths
                .get(&owner.file)
                .map_or(self.path, String::as_str);
            self.report.diagnostics.extend(Diagnostic::from_lint(self.levels,"desynced_bg_color_transition",path,sema::checked_span(snap,owner,h),"this non-zero `.bg` transition lags behind a simultaneous conditional `bg` and `color` change; remove the `.bg` transition or override it unconditionally to `0ms` so background and foreground switch on the same frame"));
        }
    }
}
fn desynced(s: &Styles<'_>) -> bool {
    let changes = |key: &str| {
        let mut covered = 0;
        let mut changes = Vec::new();
        let rest = s.get(key);
        for p in s.props.iter().rev().filter(|p| p.key == key) {
            let live = p.mask & !covered;
            covered |= p.mask;
            if live == 0 {
                continue;
            }
            if p.mask == u64::MAX {
                let mut variants = p.val.variants().map(Value::literal);
                if let Some(first) = variants.next()
                    && variants.any(|v| v != first)
                {
                    changes.push((live, p.mask, p.authored_disabled))
                }
            } else if rest.is_none_or(|v| !v.same(p.val)) {
                changes.push((live, p.mask, p.authored_disabled))
            }
        }
        changes
    };
    let colors = changes("color");
    let transition = s.transition.map_or(0, |t| t.2);
    changes("bg").iter().any(|&(x, bg, bg_disabled)| {
        colors.iter().any(|&(y, color, color_disabled)| {
            let common = x & y;
            if common == 0 {
                return false;
            }
            if bg == u64::MAX && color == u64::MAX {
                return common & transition != 0;
            }
            // Both assignments must change across the same guard boundary. The
            // transition can run on entry or on exit from that region.
            s.axes.iter().any(|(key, &axis)| {
                // A transient read becoming unavailable does not make .disabled
                // an authored common trigger for independent state changes.
                if key == ".disabled" && !(bg_disabled && color_disabled) {
                    return false;
                }
                let step = axis.trailing_zeros();
                let flip = |m: u64| ((m & axis) >> step) | ((m & !axis) << step);
                common & !flip(bg | color) & (transition | flip(transition)) != 0
            })
        })
    })
}
fn edges(key: &str) -> u8 {
    match key.split('_').nth(1) {
        Some("top") => 1,
        Some("bottom") => 2,
        Some("start" | "left") => 4,
        Some("end" | "right") => 8,
        Some("x") => 12,
        Some("y") => 3,
        _ => 15,
    }
}
fn member<'a>(p: Prop<'a>, name: &str) -> Option<Value<'a>> {
    if !p.key.starts_with("border") {
        return None;
    }
    if p.key.ends_with(name) {
        Some(p.val)
    } else {
        Some(Value {
            e: field(p.val.b, p.val.e, name)?,
            ..p.val
        })
    }
}
