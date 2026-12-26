//! Control contracts and inherited facts used by the package walk.
use super::*;
use crate::typecheck::nodes::Controller;
use fret_syntax::BuiltinDirective as D;
type Props<'b> = BTreeMap<&'b str, (Handle<HirAttr>, ExprId)>;
fn arg(b: &BodyHir, a: &Attachment, key: &str) -> Option<ExprId> {
    a.args.get(b.args())?.iter().find_map(|v| match *v {
        HirArg::Named(k, e) if b.text(k) == Some(key) => Some(e),
        _ => None,
    })
}
fn literal(b: &BodyHir, e: ExprId) -> Option<&str> {
    match b.exprs().get(e)? {
        HirExpr::Literal(Literal::Length(k) | Literal::Int(k)) => b.text(*k),
        _ => None,
    }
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
        for (index, range) in self.snapshot.source_map().statements(item, b) {
            let (code,msg)=match b.stmts()[index]{
                HirStmt::Declare(Declaration::MaxDepth,_) if !b.attachments().values().iter().any(|a|a.kind==AttachmentKind::Directive(D::Portal))=>("recursive_component_without_portal","bounded recursive component has no @portal; use a flat @virtual list for scrolling trees"),
                HirStmt::Declare(Declaration::Output,fields) if wrapped.is_some_and(|c|b.block(fields).unwrap_or_default().iter().any(|s|matches!(s,HirStmt::Binder(k) if b.text(*k).is_some_and(|n|c.output_type(n).is_none() && (c.property(n).is_some()||matches!((c,n),(Controller::HoldButton,"hold_duration")))))))=>("misplaced_controller_config","pass controller configuration properties on the wrapped root node instead of declaring an out port"),
                _=>continue,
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
                                || literal(b, m).is_some_and(|s| s.ends_with('%'))
                        }))
            {
                self.lint(e,"split_scope_unbounded_lead","give the split scope explicit bounds and avoid nesting split scopes on the same layout spine");
            }
            cx.split = true;
        }
        let mut portal = false;
        let mut projected = false;
        for s in b.block(node.children).unwrap_or_default() {
            let HirStmt::Attach(h) = *s else { continue };
            let Some(a) = b.attachments().get(h) else {
                continue;
            };
            match a.kind {
                AttachmentKind::Directive(D::Portal) => portal = true,
                AttachmentKind::Directive(D::VisualFrom) => projected = true,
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
        if !cx.portal
            && !root
            && matches!(tag, "dialog" | "Modal" | "Dialog" | "Overlay" | "overlay")
            && self
                .snapshot
                .item_id(self.owner.local)
                .and_then(|item| self.snapshot.items().name(item))
                .is_some_and(|n| n.ends_with("Pane") || n.ends_with("Panel"))
        {
            self.lint(
                id,
                "overlay_in_pane_surface",
                "move this overlay or dismiss backdrop to an overlay root or @portal",
            );
        }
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
                    && let Some(HirArg::Value(stops) | HirArg::Named(_, stops)) = args
                        .get(b.args())
                        .and_then(|a| a.get(usize::from(name == "linear_gradient")))
                    && !static_stops(b, *stops)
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
        let mut text = false;
        for s in body {
            match *s {
                HirStmt::Node(child) => {
                    if let Some(n) = b.nodes().get(child) {
                        text|=sema::nominal_name(b,n.tag).as_deref()==Some("text") && !b.block(n.children).unwrap_or_default().iter().any(|s|matches!(s,HirStmt::Control(Control::Actuals,args) if b.block(*args).unwrap_or_default().iter().any(|s|matches!(s,HirStmt::Attr(a) if matches!(b.attrs().get(*a),Some(HirAttr::Property(Some(k),_)) if matches!(b.text(*k),Some("pad"|"pad_start"|"pad_x"|"margin_start"|"offset_x")))))));
                        if !b.block(n.children).unwrap_or_default().iter().any(|s|match *s{
                    HirStmt::Part(_)|HirStmt::Attach(_)=>true,
                    HirStmt::Control(Control::Actuals,args)=>b.block(args).unwrap_or_default().iter().any(|s|matches!(s,HirStmt::Attr(a) if matches!(b.attrs().get(*a),Some(HirAttr::Property(Some(k),_)) if matches!(b.text(*k),Some("anchor"|"position"|"x"|"y"|"inset"|"offset_x"|"offset_y"|"display"))))),_=>false
                }){children+=1;}
                    }
                }
                HirStmt::Rule(h) => {
                    if let Some(rule) = b.rules().get(h)
                        && let Some(state) = sema::dot_member_name(b, rule.condition)
                    {
                        let passive = matches!(
                            tag,
                            "text" | "rich_text" | "icon" | "image" | "spacer" | "divider"
                        ) && bool_value("selectable") != Some(true)
                            && !["bg", "bg_image", "material", "hit", "skin"]
                                .iter()
                                .any(|k| p.contains_key(k));
                        if !projected && passive && matches!(state, "hover" | "pressed") {
                            self.lint(id,"unprojected_control_pseudo",&format!("`when .{state}` needs a pseudo-state unavailable here. Style the projecting part or use @visual_from"));
                        }
                        if !projected
                            && root
                            && wrapped.is_none()
                            && matches!(tag, "row" | "col" | "frame" | "stack" | "text")
                            && matches!(
                                state,
                                "checked" | "indeterminate" | "expanded" | "selected"
                            )
                            && b.parts().is_empty()
                        {
                            self.lint(id,"unprojected_control_pseudo",&format!("`when .{state}` needs a pseudo-state unavailable here. Style the projecting part or use @visual_from"));
                        }
                        if state == "disabled" && Controller::for_node_tag(tag).is_some() {
                            cx.disabled_ink = b
                                .block(rule.effects)
                                .unwrap_or_default()
                                .iter()
                                .find_map(|s| match *s {
                                    HirStmt::Attr(a) => match *b.attrs().get(a)? {
                                        HirAttr::Property(Some(k), e)
                                            if b.text(k) == Some("color") =>
                                        {
                                            Some(e)
                                        }
                                        _ => None,
                                    },
                                    _ => None,
                                });
                        }
                    }
                }
                HirStmt::Control(Control::On(_), block) => {
                    let fields = b.block(block).unwrap_or_default();
                    let name = fields.iter().find_map(|s| match *s {
                        HirStmt::Label(n) => b.text(n),
                        _ => None,
                    });
                    dismiss |= matches!(name, Some("dismiss" | "close" | "open_change"));
                    if matches!(name, Some("change" | "value_change" | "input" | "select")) {
                        for stmt in fields {
                            if let HirStmt::Control(Control::Emit, emit) = *stmt {
                                self.check_forward(emit, p);
                            }
                            if let HirStmt::Control(Control::Handler, handler) = *stmt {
                                for stmt in b.block(handler).unwrap_or_default() {
                                    if let HirStmt::Control(Control::Emit, emit) = *stmt {
                                        self.check_forward(emit, p);
                                    }
                                }
                            }
                        }
                    }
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
        if children > 1
            && matches!(
                tag,
                "listbox"
                    | "button"
                    | "toggle"
                    | "checkbox"
                    | "slider"
                    | "switch"
                    | "tabs"
                    | "radio_group"
                    | "text_input"
                    | "meter"
            )
            && dot("display").is_none()
        {
            let span = sema::checked_span(self.snapshot, self.owner, id);
            if let Some(d) = Diagnostic::from_lint(
                self.levels,
                "stacked_frame_control_children",
                self.path,
                span,
                format!("unpositioned children of `{tag}` share one frame cell"),
            ) {
                self.report.diagnostics.push(d.with_suggestion(
                    "wrap the children in `row` or `col`, or position them explicitly",
                ));
            }
        }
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
        if text
            && get("border_start")
                .and_then(|e| states::field(b, e, "width"))
                .or_else(|| get("border_start_width"))
                .and_then(|e| literal(b, e))
                .is_some_and(|s| !is_identity(s))
            && !["pad", "pad_x", "pad_start", "skin"]
                .iter()
                .any(|k| get(k).is_some())
        {
            self.lint(id,"border_start_text_clearance","container declares a visible inline-start border while hosting text without positive inline-start padding; add a non-zero pad_start, pad_x, or pad floor");
        }
        if let Some(axis) = match dot("cursor") {
            Some("col_resize") => Some("w"),
            Some("row_resize") => Some("h"),
            _ => None,
        } && let Some(extent) = get(axis)
            .and_then(|e| literal(b, e))
            .and_then(|s| s.strip_suffix("dp"))
            .and_then(|s| s.parse::<f32>().ok())
        {
            if extent <= 0. {
                self.lint(id,"resize_handle_discoverability","resize/drag handle has non-positive (0dp) layout extent on an axis and cannot receive pointer hits even with hit_slop");
            } else if extent < 10. && get("hit_slop").is_none() {
                self.lint(id,"resize_handle_discoverability",&format!("resize/drag handle hit target is {extent:.1}dp (< 10dp); widen the handle or increase hit_slop to at least 10dp"));
            }
        }
    }
    fn check_forward(&mut self, emit: Block, props: &Props<'_>) {
        let b = self.b;
        for s in b.block(emit).unwrap_or_default() {
            if let HirStmt::Argument(h) = *s
                && let Some(&HirArg::Value(e) | &HirArg::Named(_, e)) = b.args().get(h.index())
                && let Some(name) = sema::body_path_string(b, e)
                && b.params()
                    .values()
                    .iter()
                    .any(|p| b.text(p.name) == Some(&name) && p.inout.is_none())
                && [
                    "value",
                    "text",
                    "query",
                    "checked",
                    "selected",
                    "selection",
                    "page",
                    "key",
                    "keys",
                ]
                .iter()
                .any(|k| {
                    props
                        .get(k)
                        .and_then(|(_, v)| sema::body_path_string(b, *v))
                        .as_deref()
                        == Some(name.as_str())
                })
            {
                self.lint(e,"stale_change_prop_emit","bind and forward the event payload instead of the enclosing component's previous input");
            }
        }
    }
}
fn static_stops(b: &BodyHir, e: ExprId) -> bool {
    let mut pending = vec![e];
    while let Some(id) = pending.pop() {
        match b.exprs().get(id) {
            Some(HirExpr::Literal(_) | HirExpr::TokenRef(..) | HirExpr::DotMember { .. }) => {}
            Some(HirExpr::Tuple(args) | HirExpr::List(args)) => {
                pending.extend(args.get(b.args()).unwrap_or_default().iter().filter_map(
                    |a| match *a {
                        HirArg::Value(v) => Some(v),
                        _ => None,
                    },
                ))
            }
            _ => return false,
        }
    }
    true
}
