//! Visible content, labels and surface placement through component calls.
use super::*;
use sema::component::{node_body_block as body, node_prop_expr as prop};
pub(super) fn content_count(b: &BodyHir, n: &HirNode) -> usize {
    crate::hir::worklist::run(
        &mut (),
        (Some(n), Block::default(), false),
        async |mut frame, (node, a, branches)| {
            let a = if let Some(n) = node {
                if let Some(count) = leaf_count(b, n) {
                    return count;
                }
                let Some(a) = body(b, n) else { return 0 };
                a
            } else {
                a
            };
            let mut count = 0;
            for s in b.block(a).unwrap_or_default() {
                let n = match *s {
                    HirStmt::Node(h) => {
                        let Some(n) = b.nodes().get(h) else { continue };
                        frame.child((Some(n), Block::default(), false)).await
                    }
                    HirStmt::Slot(h) => usize::from(!matches!(
                        b.slots()
                            .get(h)
                            .and_then(|s| s.name)
                            .and_then(|k| b.text(k)),
                        Some("actions" | "icon" | "trigger")
                    )),
                    HirStmt::Control(c, a) => {
                        frame
                            .child((
                                None,
                                a,
                                matches!(c, Control::If | Control::IfLet | Control::Match),
                            ))
                            .await
                    }
                    _ => 0,
                };
                count = if branches { count.max(n) } else { count + n };
            }
            count
        },
    )
}
fn leaf_count(b: &BodyHir, n: &HirNode) -> Option<usize> {
    if prop(b, n, "a11y").and_then(|e| sema::dot_member_name(b, e)) == Some("decorative")
        || matches!(
            prop(b, n, "visible").and_then(|e| b.exprs().get(e)),
            Some(HirExpr::Literal(Literal::Bool(false)))
        )
    {
        return Some(0);
    }
    if matches!(
        sema::nominal_name(b, n.tag).as_deref(),
        Some("text" | "rich_text")
    ) {
        return Some(usize::from(
            !matches!(first_arg(b,n).and_then(|e|b.exprs().get(e)),Some(HirExpr::Literal(Literal::Str(k)|Literal::RawStr(k))) if b.text(*k).and_then(sema::decode_literal_string).is_some_and(|s|s.trim().is_empty())),
        ));
    }
    None
}
fn unlabelled(
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
    b: &BodyHir,
    n: &HirNode,
    depth: u8,
) -> bool {
    if depth >= 12
        || content_count(b, n) > 0
        || [
            "label",
            "a11y_label",
            "aria_label",
            "labelled_by",
            "aria_labelled_by",
            "a11y_labelled_by",
        ]
        .iter()
        .any(|k| prop(b, n, k).is_some())
    {
        return false;
    }
    let tag = sema::nominal_name(b, n.tag).unwrap_or_default();
    if matches!(tag.as_str(), "button" | "toggle" | "base_button") {
        return !body_nodes(b, n).iter().any(|&h| {
            b.nodes().get(h).is_some_and(|child| {
                sema::nominal_name(b, child.tag).is_some_and(|tag| {
                    Controller::for_node_tag(&tag).is_some()
                        || u.resolve(owner.file, &tag).is_some_and(|sym| {
                            u.component_contract(sym.owner)
                                .is_some_and(|c| c.wraps.is_some())
                                || layout::component_action(
                                    u,
                                    sym.owner,
                                    body_nodes(b, child).is_empty(),
                                    0,
                                )
                        })
                })
            })
        });
    }
    u.resolve(owner.file, &tag)
        .and_then(|s| Some((s.owner, u.body(s.owner)?.2)))
        .is_some_and(|(o, b)| root_node(b).is_some_and(|n| unlabelled(u, o, b, n, depth + 1)))
}
impl Walk<'_> {
    pub(super) fn surfaces(
        &mut self,
        id: NodeId,
        n: &HirNode,
        callee: Option<&sema::ComponentContract>,
        parent: layout::Context,
        cx: &layout::Context,
        r: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let u = r.universe;
        let effective = effective_node(u, self.owner, b, n);
        let s = &effective.styles;
        let tag = sema::nominal_name(b, n.tag).unwrap_or_default();
        let name = callee.map_or(tag.as_str(), |c| &c.name);
        let dot = |k: &str| s.get(k).and_then(Value::dot);
        let role = dot("role")
            .or_else(|| dot("a11y_role"))
            .or_else(|| dot("layer"));
        let spread = forwards_props(b, n);
        if !parent.interactive && !spread && unlabelled(u, self.owner, b, n, 0) {
            self.lint(
                id,
                "icon_only_control_missing_a11y_label",
                "give this control visible text, a11y_label or a labelled_by relation",
            );
        }
        let popup =
            sema::component::node_has_directive(b, n, fret_syntax::BuiltinDirective::AnchorTo)
                || matches!(
                    name,
                    "popup" | "popover" | "dialog" | "Popup" | "Popover" | "Dialog"
                )
                || matches!(role, Some("dialog" | "alertdialog" | "popover" | "popup"));
        let content = parent.popup
            || matches!(role, Some("listbox" | "menu" | "dialog"))
            || wire_role(b, n) == Some("content")
                && matches!(
                    self.wrapped_controller,
                    Some(RootController::Native(
                        Controller::Overlay
                            | Controller::HoverOverlay
                            | Controller::Menu
                            | Controller::Select
                            | Controller::Combobox
                    ))
                );
        if let Some(w) = s.axis("w") {
            let fixed = |v: Value<'_>| {
                v.number()
                    .is_some_and(|(n, u)| n > 0. && matches!(u, "dp" | "rem" | "px"))
            };
            if popup && fixed(w)
                || content
                    && (!popup && fixed(w)
                        || w.clamp().is_some_and(|[lo, _, _]| lo.is_some_and(fixed)))
            {
                let code = if popup && fixed(w) {
                    "unbounded_popup_width"
                } else {
                    "unbounded_popup_content_width"
                };
                let message = "bound the popup with w: clamp(0dp, preferred, 100vw)";
                if w.owner == self.owner {
                    self.lint(w.e, code, message)
                } else {
                    self.lint(id, code, message)
                }
            }
        }
        let component = self
            .snapshot
            .item_id(self.owner.local)
            .and_then(|id| self.snapshot.items().name(id))
            .unwrap_or_default();
        if !cx.portal
            && !is_root(b, id)
            && ["Panel", "Pane", "Bar"]
                .iter()
                .any(|suffix| component.ends_with(suffix))
        {
            let backdrop = ["w", "h"]
                .iter()
                .all(|k| s.axis(k).and_then(Value::dot) == Some("fill"))
                && body(b, n).and_then(|a| b.block(a)).is_some_and(|stmts| {
                    stmts.iter().any(|s|{
                matches!(*s,HirStmt::Control(Control::On(_),a) if block_name(b,a)==Some("press"))
            })
                });
            let command = callee.is_some_and(|c| {
                c.wraps
                    .as_ref()
                    .is_some_and(|w| w.path.ends_with("CommandPalette"))
                    && !crate::hir::wire_table::WireRole::lookup("CommandPalette", "Trigger")
                        .is_some_and(|w| {
                            c.state_scopes
                                .controller_roles
                                .contains_key(&(w.controller.0, w.role.0))
                        })
            }) && !b
                .nodes()
                .values()
                .iter()
                .any(|child| wire_role(b, child) == Some("trigger"));
            if matches!(name, "dialog" | "Dialog" | "Modal" | "Overlay" | "overlay")
                || backdrop
                || command
            {
                self.lint(
                    id,
                    "overlay_in_pane_surface",
                    "move this overlay or dismiss backdrop to an overlay root or @portal",
                );
            }
        }
        if callee.is_none()
            && !matches!(tag.as_str(), "render_slot" | "canvas")
            && let Some(cursor) = s.get("cursor")
        {
            self.resize_handle(id, n, s, cursor, r);
        }
        let side = if dot("direction") == Some("rtl") {
            "right"
        } else {
            "left"
        };
        let edge = |suffix: &str| {
            [
                "border_start",
                &format!("border_{side}"),
                "border_x",
                "border",
            ]
            .iter()
            .find_map(|k| {
                s.get(&format!("{k}_{suffix}")).or_else(|| {
                    let v = s.get(k)?;
                    Some(Value {
                        e: states::field(v.b, v.e, suffix)?,
                        ..v
                    })
                })
            })
        };
        if callee.is_none()
            && edge("width")
                .and_then(Value::number)
                .is_some_and(|(n, _)| n > 0.)
            && edge("color").is_some_and(|v| !is_transparent_color(v, r))
            && !matches!(dot("align_x"), Some("center" | "end"))
        {
            let pad = s.get("pad_start").or_else(|| s.get("pad_x")).or_else(|| {
                s.get("pad").and_then(|v| {
                    if matches!(v.b.exprs().get(v.e), Some(HirExpr::Record(_))) {
                        ["start", side, "x"].iter().find_map(|k| {
                            Some(Value {
                                e: states::field(v.b, v.e, k)?,
                                ..v
                            })
                        })
                    } else {
                        Some(v)
                    }
                })
            });
            let flush = pad.is_none_or(|v| {
                v.number()
                    .or_else(|| {
                        let name = sema::body_path_string(v.b, v.e)?;
                        let p =
                            v.b.params()
                                .values()
                                .iter()
                                .find(|p| v.b.text(p.name) == Some(&name))?;
                        numeric(v.b, p.default?)
                    })
                    .is_some_and(|(n, _)| n <= 0.)
            });
            let label = body(b, n).and_then(|a| b.block(a)).and_then(|stmts| {
                stmts.iter().find_map(|s| match *s {
                    HirStmt::Node(h) => Some(b.nodes().get(h).is_some_and(|n| {
                        sema::nominal_name(b, n.tag).as_deref() == Some("text")
                            && !matches!(
                                prop(b, n, "text_align").and_then(|e| sema::dot_member_name(b, e)),
                                Some("center" | "end")
                            )
                            && ![
                                "pad_start",
                                "pad",
                                "pad_x",
                                "margin",
                                "margin_start",
                                "offset_inline",
                            ]
                            .iter()
                            .any(|k| prop(b, n, k).is_some())
                    })),
                    HirStmt::Slot(h) => Some(b.slots().get(h).is_some_and(|s| s.has_fallback)),
                    _ => None,
                })
            });
            if flush && label == Some(true) {
                self.lint(id,"border_start_text_clearance","container declares a visible inline-start border while hosting text without positive inline-start padding; add a non-zero pad_start, pad_x, or pad floor");
            }
        }
    }
}

fn is_transparent_color(v: Value<'_>, r: &mut HirResolver<'_>) -> bool {
    v.variants().all(|x| {
        x.dot() == Some("transparent")
            || x.literal()
                .and_then(sema::parse_color_literal)
                .is_some_and(|c| c[3] == 0)
            || r.eval_const_expr(x.owner, x.b, x.e, &BTreeMap::new(), None)
                .and_then(|v| v.as_linear_rgba())
                .is_some_and(|c| c[3] == 0.)
    })
}

fn hidden(s: &Styles<'_>) -> bool {
    s.get("display").and_then(Value::dot) == Some("none")
        || s.get("visible").is_some_and(|v| {
            matches!(
                v.b.exprs().get(v.e),
                Some(HirExpr::Literal(Literal::Bool(false)))
            )
        })
}
fn invisible(s: &Styles<'_>, r: &mut HirResolver<'_>) -> bool {
    if hidden(s)
        || s.get("opacity")
            .and_then(Value::number)
            .is_some_and(|(n, _)| n == 0.)
    {
        return true;
    }
    !s.props.iter().any(|p| {
        p.mask == u64::MAX
            && (p.key.starts_with("border")
                || matches!(p.key, "gradient" | "bg_image" | "material"))
    }) && s.get("bg").is_none_or(|v| is_transparent_color(v, r))
}
fn renders_visible_content(
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
    b: &BodyHir,
    n: &HirNode,
    s: &Styles<'_>,
    r: &mut HirResolver<'_>,
) -> bool {
    if hidden(s)
        || s.get("opacity")
            .and_then(Value::number)
            .is_some_and(|(n, _)| n == 0.)
    {
        return false;
    }
    if !invisible(s, r) {
        return true;
    }
    let Some(tag) = sema::nominal_name(b, n.tag) else {
        return false;
    };
    matches!(
        tag.as_str(),
        "text" | "rich_text" | "icon" | "image" | "sprite" | "canvas" | "svg"
    ) || u
        .resolve(owner.file, &tag)
        .is_some_and(|sym| sym.kind == ItemKind::Component)
}
impl Walk<'_> {
    fn resize_handle(
        &mut self,
        id: NodeId,
        node: &HirNode,
        s: &Styles<'_>,
        cursor: Value<'_>,
        r: &mut HirResolver<'_>,
    ) {
        const RULE: &str = "resize_handle_discoverability";
        let b = self.b;
        let mut narrow = None;
        let mut zero = false;
        let mut handle = false;
        if hidden(s) {
            return;
        }
        for v in cursor.variants() {
            let axes = match v.dot() {
                Some("col_resize") => [true, false],
                Some("row_resize") => [false, true],
                Some("grab" | "grabbing") => [true, true],
                _ => continue,
            };
            handle = true;
            for (i, axis) in ["w", "h"].iter().enumerate() {
                let Some(size) = s.axis(axis) else { continue };
                let slop = if let Some(v) = s.get("hit_slop") {
                    if let Some((n, _)) = v.number() {
                        Some(2. * n)
                    } else if matches!(v.b.exprs().get(v.e), Some(HirExpr::Record(_))) {
                        Some(
                            if i == 0 {
                                ["start", "end"]
                            } else {
                                ["top", "bottom"]
                            }
                            .iter()
                            .filter_map(|k| {
                                states::field(v.b, v.e, k)
                                    .and_then(|e| numeric(v.b, e))
                                    .map(|v| v.0)
                            })
                            .sum(),
                        )
                    } else {
                        None
                    }
                } else {
                    Some(0.)
                };
                let size = skin_argument(r.universe, self.owner, b, node, size).unwrap_or(size);
                for v in size.variants() {
                    let v = v.clamp().map_or(v, |[_, pref, hi]| {
                        pref.filter(|p| p.dot() != Some("fit")).or(hi).unwrap_or(v)
                    });
                    let Some((extent, "dp" | "px")) = v.number() else {
                        continue;
                    };
                    if extent <= 0. {
                        zero = true
                    } else if axes.get(i).copied().unwrap_or(false)
                        && let Some(slop) = slop
                        && extent + slop < 10.
                    {
                        narrow = Some(extent + slop)
                    }
                }
            }
        }
        if !handle {
            return;
        }
        if zero {
            self.lint(id,RULE,"resize/drag handle has non-positive (0dp) layout extent on an axis and cannot receive pointer hits even with hit_slop");
        } else if let Some(extent) = narrow {
            self.lint(id,RULE,&format!("resize/drag handle hit target is {extent:.1}dp (< 10dp); widen the handle or increase hit_slop to at least 10dp"));
        }
        if invisible(s, r)
            && !body(b, node).and_then(|a| b.block(a)).is_some_and(|items| {
                items.iter().any(|s| {
                    matches!(
                        s,
                        HirStmt::Slot(_)
                            | HirStmt::Control(
                                Control::If | Control::IfLet | Control::Match | Control::For,
                                _
                            )
                    )
                })
            })
            && !body_nodes(b, node)
                .into_iter()
                .filter_map(|h| b.nodes().get(h))
                .any(|n| {
                    let eff = effective_node(r.universe, self.owner, b, n);
                    renders_visible_content(r.universe, self.owner, b, n, &eff.styles, r)
                })
        {
            self.lint(id,RULE,"resize/drag handle is invisible at rest; render a subtle resting hairline or grip indicator so it is discoverable");
        }
    }
}

// A handle skin may take its hit extent from a length parameter. Resolve it
// at the attachment site while retaining the caller as the diagnostic site.
fn skin_argument<'a>(
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
    b: &'a BodyHir,
    node: &HirNode,
    v: Value<'a>,
) -> Option<Value<'a>> {
    if v.owner.local.kind != ItemKind::Skin {
        return None;
    }
    let name = sema::body_path_string(v.b, v.e)?;
    let param =
        v.b.params()
            .values()
            .iter()
            .find(|p| v.b.text(p.name) == Some(&name))?;
    let skin = prop(b, node, "skin")?;
    if let Some(HirExpr::Call { callee, args }) = b.exprs().get(skin)
        && u.resolve(owner.file, &sema::body_path_string(b, *callee)?)?
            .owner
            == v.owner
    {
        for arg in args.get(b.args())? {
            if let HirArg::Named(k, e) = *arg
                && b.text(k) == Some(&name)
            {
                return Some(Value { owner, b, e });
            }
        }
    }
    Some(Value {
        e: param.default?,
        ..v
    })
}

// These are paint facts only. Fills still resolve data and token names in
// their lexical owner.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Ink {
    fg: Option<V>,
    bg: Option<V>,
}
pub(super) fn proof(inks: &[Ink]) -> ProofStatus {
    let mut status = ProofStatus::Proved;
    for ink in inks {
        match contrast(ink.fg.as_ref(), ink.bg.as_ref()) {
            ProofStatus::Failed => return ProofStatus::Failed,
            ProofStatus::Unknown => status = ProofStatus::Unknown,
            _ => {}
        }
    }
    if inks.is_empty() {
        ProofStatus::Unknown
    } else {
        status
    }
}
fn apply(
    r: &mut HirResolver<'_>,
    o: OwnerId,
    b: &BodyHir,
    node: &HirNode,
    base: &[Ink],
    themed: bool,
) -> Vec<Ink> {
    let reset = sema::component::node_has_directive(b, node, fret_syntax::BuiltinDirective::Portal);
    let themed = themed || sema::component::structure::node_items(b,node).any(|s| matches!(s,HirStmt::Attach(id) if b.attachments().get(id).is_some_and(|a|a.patch.is_some())));
    let skin = prop(b, node, "skin");
    let styles = Styles::collect(r.universe, o, b, node.children, skin);
    if styles.uncertain
        || skin.is_some() && styles.props.is_empty()
        || styles.props.iter().any(|p| {
            matches!(
                p.key,
                "gradient" | "bg_gradient" | "material" | "opacity" | "bg_image"
            )
        })
    {
        return vec![Ink::default()];
    }
    let mut out = Vec::new();
    for i in 0..(1usize << styles.axes.len().min(6)) {
        let value = |key: &str| {
            styles
                .props
                .iter()
                .rev()
                .find(|p| p.key == key && p.mask & (1u64 << i) != 0)
                .map(|p| p.val)
        };
        let mut fold = |v: Value<'_>| {
            if themed && matches!(v.b.exprs().get(v.e), Some(HirExpr::TokenRef(..))) {
                return None;
            }
            r.eval_const_expr(v.owner, v.b, v.e, &Default::default(), None)
        };
        let fg = value("color")
            .filter(|v| v.dot() != Some("inherit"))
            .map(&mut fold);
        let bg = value("bg")
            .filter(|v| !matches!(v.dot(), Some("inherit" | "transparent")))
            .map(fold);
        for inherited in base {
            let mut ink = if reset {
                Ink::default()
            } else {
                inherited.clone()
            };
            if value("typography_boundary").is_some_and(|v| v.dot() == Some("reset")) {
                ink.fg = None;
            }
            if let Some(v) = &fg {
                ink.fg = v.clone();
            }
            if let Some(v) = &bg {
                ink.bg = v.clone();
            }
            if !out.contains(&ink) {
                out.push(ink);
            }
            if out.len() > 16 {
                return vec![Ink::default()];
            }
        }
    }
    out
}
impl Walk<'_> {
    pub(super) fn rendered_ink(
        &mut self,
        parent: layout::Context,
        node: &HirNode,
        r: &mut HirResolver<'_>,
    ) -> Option<usize> {
        let b = self.b;
        let target = parent
            .caller
            .and_then(|n| b.nodes().get(n))
            .and_then(|n| sema::nominal_name(b, n.tag))
            .and_then(|tag| r.universe.resolve(self.owner.file, &tag))
            .and_then(|s| self.inputs.summaries.get(&s.owner));
        let mut inks = if let Some(summary) = target {
            let key = parent
                .fill
                .and_then(|a| block_name(b, a))
                .unwrap_or_default();
            let hosts = match summary.slot_surface_contracts.get(key).map(|s| &s.rendered) {
                Some(SlotHostProjection::Uniform(h)) => vec![*h],
                Some(SlotHostProjection::MultiBranch(bs)) => bs.iter().map(|b| b.host).collect(),
                _ => Vec::new(),
            };
            let mut inks = Vec::new();
            for host in hosts {
                let o = host.node.owner;
                let Some((snap, _, hb)) = r.universe.body(o) else {
                    inks.push(Ink::default());
                    continue;
                };
                if host.node.resolve(snap).is_none() {
                    inks.push(Ink::default());
                    continue;
                }
                let Some(span) = sema::checked_span(snap, o, host.node.id) else {
                    inks.push(Ink::default());
                    continue;
                };
                let mut chain = hb
                    .nodes()
                    .iter()
                    .filter_map(|(id, n)| {
                        let (a, z) = sema::checked_span(snap, o, id)?;
                        (a <= span.0 && z >= span.1).then_some((a, n))
                    })
                    .collect::<Vec<_>>();
                chain.sort_by_key(|v| v.0);
                let mut branch = vec![Ink::default()];
                for (_, host) in chain {
                    branch = apply(r, o, hb, host, &branch, self.themed_tokens);
                }
                inks.extend(branch);
            }
            if inks.is_empty() {
                inks.push(Ink::default());
            }
            inks
        } else {
            self.inks.get(parent.ink?)?.clone()
        };
        inks = apply(r, self.owner, b, node, &inks, self.themed_tokens);
        let id = self.inks.len();
        self.inks.push(inks);
        Some(id)
    }
}
