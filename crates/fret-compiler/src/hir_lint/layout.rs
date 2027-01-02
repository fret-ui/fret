//! Parent sizing and accessibility facts propagated through control-flow blocks.
use super::*;
use crate::{LintLevel, lint_facts::builtin_role};
use fr_layout::{Axis, CallSiteFr, ContextEnv, EvalEnvs, FrContext, ParamEnv};
use fret_loader::schema::AuthoringSchema;
use fret_syntax::BuiltinDirective;

fn portal_only_wrapper(body: &BodyHir, node: &HirNode, styles: &Styles<'_>) -> bool {
    use sema::component::{node_body_block, node_has_directive};

    let Some(children) = node_body_block(body, node).and_then(|block| body.block(block)) else {
        return false;
    };
    let is_portal = |child: &HirNode| node_has_directive(body, child, BuiltinDirective::Portal);
    !children.is_empty()
        && children.iter().all(|stmt| match *stmt {
            HirStmt::Node(id) => body.nodes().get(id).is_some_and(is_portal),
            _ => false,
        })
        && !is_portal(node)
        && !node_has_directive(body, node, BuiltinDirective::PortalHost)
        && !styles.uncertain
        && styles.props.iter().all(|prop| match prop.key {
            "display" => prop.val.dot() == Some("auto"),
            "key" | "gap" | "align_x" | "align_y" | "wrap" | "direction" => true,
            _ => false,
        })
}

#[derive(Default, Clone, Copy)]
pub(super) struct Context {
    pub(super) repeated: bool,
    pub(super) split: bool,
    pub(super) portal: bool,
    pub(super) dynamic_theme: Option<Handle<Attachment>>,
    pub(super) disabled_ink: Option<[u32; 4]>,
    pub(super) controller: Option<Controller>,
    pub(super) role: Option<&'static str>,
    pub(super) interactive: bool,
    pub(super) blocked: bool,
    pub(super) ltr: bool,
    parent: bool,
    pub(super) inline: bool,
    stretch: bool,
    fr: FrContext,
    caller_parent_fr: FrContext,
    pub(super) caller: Option<NodeId>,
    pub(super) ink: Option<usize>,
    pub(super) fill: Option<Block>,
    pub(super) popup: bool,
    pub(super) trigger: bool,
    pub(super) overlay_auto_opens: bool,
    narrow: bool,
    scroll_ancestor: bool,
    scroll_axis_horizontal: bool,
    pub(super) scroll: [bool; 2],
    fits: [bool; 2],
    auto_row: bool,
}
impl Walk<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout(
        &mut self,
        id: NodeId,
        tag: &str,
        props: &BTreeMap<&str, (Handle<HirAttr>, ExprId)>,
        parent: Context,
        spread: bool,
        pointer: bool,
        resolver: &mut HirResolver<'_>,
    ) -> Context {
        self.scroll_viewport_padding(tag, props, resolver);
        let b = self.b;
        let get = |k: &str| props.get(k).map(|v| v.1);
        let dot = |k: &str| sema::dot_member_name(b, get(k)?);
        let explicit = dot("role").or_else(|| dot("a11y_role"));
        let role = if dot("a11y") == Some("decorative")
            || tag == "icon" && get("a11y").is_none() && get("a11y_label").is_none()
        {
            None
        } else {
            explicit.or(Some(tag)).and_then(builtin_role)
        };
        let Some(node) = b.nodes().get(id) else {
            return parent;
        };
        let u = resolver.universe;
        let effective = effective_node(u, self.owner, b, node);
        let tag = effective.tag.as_str();
        let styles = &effective.styles;
        let real = |key: &str| styles.get(key).and_then(Value::dot);
        let scroll_axis_horizontal = if tag == "scroll_view" {
            matches!(real("axis"), Some("x" | "row"))
        } else {
            parent.scroll_axis_horizontal
        };
        let mut scroll = if tag == "scroll_view" {
            axes(real("axis"))
        } else if real("display") == Some("contents") {
            parent.scroll
        } else {
            [false; 2]
        };
        let mut sizes = [styles.axis("w"), styles.axis("h")];
        if tag == "spacer"
            && let Some(e) = first_arg(b, node)
        {
            let size = if parent.inline {
                &mut sizes[0]
            } else {
                &mut sizes[1]
            };
            *size = Some(Value {
                owner: self.owner,
                b,
                e,
            })
        }
        let mut fits =
            sizes.map(|v| v.is_some_and(|v| v.variants().any(|x| x.dot() == Some("fit"))));
        let auto_row =
            tag == "row" && sizes[0].is_none() && !parent.stretch && parent.parent && !spread;
        let implicit = !spread;
        let original = sema::nominal_name(b, node.tag).unwrap_or_default();
        if implicit
            && !pointer
            && matches!(original.as_str(), "row" | "col" | "box" | "frame" | "stack")
            && portal_only_wrapper(b, node, styles)
        {
            self.lint(
                id,
                "portal_only_wrapper_needs_display_contents",
                "set display: .contents so this portal-only wrapper does not add an empty item to the parent layout",
            );
        }
        let callee = u
            .resolve(self.owner.file, &original)
            .and_then(|s| u.component_contract(s.owner));
        if implicit
            && parent.scroll_ancestor
            && sema::nominal_name(b, node.tag).as_deref() == Some("scroll_view")
            && styles
                .props
                .iter()
                .filter(|p| p.key == "overscroll")
                .fold(0, |m, p| m | p.mask)
                != u64::MAX
        {
            self.lint(
                id,
                "nested_scroll_missing_overscroll",
                "set overscroll explicitly on the nested scroll_view",
            );
        }
        let margin = [
            "margin",
            "margin_x",
            "margin_start",
            "margin_end",
            "margin_left",
            "margin_right",
        ]
        .into_iter()
        .filter_map(get)
        .any(|e| match b.exprs().get(e) {
            Some(HirExpr::Literal(Literal::Length(k) | Literal::Int(k))) => {
                !b.text(*k).is_some_and(is_identity)
            }
            _ => true,
        });
        if parent.parent
            && !parent.inline
            && get("truncate").is_some_and(|v| {
                matches!(
                    b.exprs().get(v),
                    Some(HirExpr::Literal(Literal::Bool(true)))
                ) || matches!(sema::dot_member_name(b, v), Some("ellipsis" | "middle"))
            })
            && margin
        {
            self.lint(
                id,
                "truncate_with_inline_margin",
                "inline margin reduces the content width available for ellipsis truncation",
            );
        }
        if implicit
            && tag == "scroll_view"
            && scroll
                .into_iter()
                .zip(fits)
                .zip(sizes)
                .zip(parent.fits)
                .any(|(((scroll, fit), size), parent_fit)| {
                    scroll && (fit || size.is_none() && parent_fit)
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
            && !matches!(real("display"), Some("contents" | "none"))
            && parent
                .scroll
                .into_iter()
                .zip(sizes)
                .zip(sizes.into_iter().rev())
                .any(|((scroll, size), other)| {
                    scroll
                        && size.is_none_or(shrinkable)
                        && !(styles
                            .get("aspect_ratio")
                            .and_then(Value::number)
                            .is_some_and(|(n, _)| n > 0.)
                            && other.is_some_and(definite))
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
        if tag == "scroll_view"
            && let Some(c) = u.resolve(self.owner.file, &original)
            && let Some(pos) = slot_placement(u, c.owner, "", None, None, self.lut, resolver, 0)
        {
            scroll = pos.scroll;
        }
        let empty_env = ParamEnv::new();
        let parent_contexts = parent
            .fr
            .context_scope
            .and_then(|idx| self.contexts.get(idx))
            .cloned()
            .unwrap_or_default();
        let empty_owner_envs = EvalEnvs {
            params: BTreeMap::new(),
            contexts: parent_contexts.clone(),
        };
        let resolved =
            fr_layout::resolve_effective_root(u, self.owner, b, node, &empty_env, &parent_contexts);
        let parent_resolved = parent
            .fr
            .layout_parent_node
            .and_then(|pid| b.nodes().get(pid))
            .map(|pnode| {
                fr_layout::resolve_effective_root(
                    u,
                    self.owner,
                    b,
                    pnode,
                    &empty_env,
                    &parent_contexts,
                )
            });
        let summary = fr_layout::analyze_node_layout(
            resolved.root_owner,
            resolved.root_b,
            resolved.root_node,
            &resolved.tag,
            &resolved.styles,
            resolved.spread_axis,
            &resolved.env,
            &parent.fr,
            parent_resolved.as_ref().map(|r| &r.styles),
            scroll,
            self.lut,
            resolver,
        );
        let control = callee
            .and_then(|c| c.wraps.as_ref())
            .and_then(|w| Controller::for_tag(&w.path))
            .or_else(|| Controller::for_node_tag(&original))
            .or_else(|| match self.wrapped_controller {
                Some(RootController::Native(c)) if is_root(b, id) => Some(c),
                _ => None,
            });
        let choice = matches!(
            control,
            Some(Controller::RadioGroup | Controller::CheckboxGroup | Controller::ToggleGroup)
        );
        let activation = matches!(
            control,
            Some(
                Controller::Button
                    | Controller::HoldButton
                    | Controller::Toggle
                    | Controller::Switch
                    | Controller::Checkbox
            )
        );
        let explicit_trigger = activation
            && (body_nodes(b, node).into_iter().any(|h| {
                b.nodes()
                    .get(h)
                    .is_some_and(|n| wire_role(b, n) == Some("trigger"))
            }) || callee
                .is_some_and(|c| c.slots.values().any(|s| s.parts.contains("trigger"))));
        let owns =
            assigned_action(parent.controller.or(control), wire_role(b, node)) || parent.trigger;
        let interactive = role.is_some()
            || action_role(real("role"))
            || activation
            || callee.is_none()
                && pointer
                && (matches!(dot("focus_mode"), Some("all" | "click" | "accessibility"))
                    || matches!(
                        get("focusable").and_then(|e| b.exprs().get(e)),
                        Some(HirExpr::Literal(Literal::Bool(true)))
                    ));
        if parent.interactive
            && !owns
            && !matches!(dot("hit"), Some("none" | "passthrough"))
            && (interactive
                || choice
                || control == Some(Controller::Rating)
                || callee.is_some_and(|c| {
                    component_action(u, c.owner, body_nodes(b, node).is_empty(), 0)
                }))
        {
            self.lint(
                id,
                "nested_interactive_control",
                "place independent interactive controls beside the ancestor action or focus owner",
            );
        }
        let h = sizes[1];
        let narrow = matches!(tag, "row" | "flow" | "button" | "base_button")
            && get("wrap").is_none()
            && h.is_some_and(|v| {
                let v = v.clamp().and_then(|a| a[2]).unwrap_or(v);
                let literal = v.number().is_some_and(|(n, u)| u == "dp" && n <= 40.);
                literal
                    || match resolver.eval_const_expr(v.owner, v.b, v.e, &BTreeMap::new(), None) {
                        Some(V::Length {
                            unit_tag: fret_loader::LEN_TAG_DP,
                            value_bits,
                        }) => f32::from_bits(value_bits) <= 40.,
                        _ => false,
                    }
            });
        if tag == "text"
            && parent.narrow
            && styles
                .get("max_lines")
                .and_then(Value::number)
                .is_none_or(|(n, _)| n != 1.)
            && !styles.get("truncate").is_some_and(|v| {
                matches!(
                    v.b.exprs().get(v.e),
                    Some(HirExpr::Literal(Literal::Bool(true)))
                ) || matches!(v.dot(), Some("ellipsis" | "middle"))
            })
            && first_arg(b, node)
                .or_else(|| get("text"))
                .is_some_and(|e| !matches!(b.exprs().get(e), Some(HirExpr::Literal(_))))
        {
            self.lint(
                id,
                "narrow_single_line_text",
                "give dynamic text in this narrow bar max_lines: 1 or truncate: true",
            );
        }
        let mut text = false;
        let mut other = false;
        let mut unaligned = false;
        let mut count = 0;
        for child in body_nodes(b, node)
            .into_iter()
            .filter_map(|c| b.nodes().get(c))
        {
            let item = effective_node(u, self.owner, b, child);
            let key = |k: &str| item.styles.get(k).and_then(Value::dot);
            if matches!(item.tag.as_str(), "text" | "icon" | "rich_text") {
                count += 1;
                text |= item.tag == "text";
                unaligned |= !matches!(
                    key("self_align_y").or_else(|| key("self_align")),
                    Some("center" | "end")
                ) && !key("anchor")
                    .is_some_and(|v| v.starts_with("center") || v.starts_with("bottom"))
                    && item
                        .styles
                        .get("max_lines")
                        .and_then(Value::number)
                        .is_none_or(|(n, _)| n <= 1.);
            } else if !matches!(item.tag.as_str(), "spacer" | "divider")
                && key("a11y") != Some("decorative")
            {
                other = true;
            }
        }
        if text
            && !matches!(
                control,
                Some(Controller::ScrollArea | Controller::ScrollBar)
            )
            && matches!(
                tag,
                "col"
                    | "row"
                    | "frame"
                    | "flow"
                    | "grid"
                    | "grid_lanes"
                    | "stack"
                    | "box"
                    | "button"
                    | "base_button"
            )
            && real("overflow_y").or_else(|| real("overflow")) == Some("clip")
            && h.is_some_and(|v| v.variants().all(|x| self.non_scaling(x, resolver)))
        {
            self.lint(id,"clipped_fixed_dp_text_container","let the clipped text container grow with accessibility text scale using .fit or a text-relative height");
        }
        let on_press = sema::component::node_body_block(b, node)
            .and_then(|a| b.block(a))
            .is_some_and(|s| {
                s.iter().any(|st| {
                    let HirStmt::Control(Control::On(_), a) = *st else {
                        return false;
                    };
                    matches!(block_name(b, a), Some("press" | "click"))
                })
            });
        if !other
            && unaligned
            && (role.is_some()
                || on_press
                || matches!(tag, "row" | "button" | "base_button")
                    && get("skin").is_some()
                    && styles.get("bg").is_some()
                    && styles.get("radius").is_some())
            && (count == 1 || matches!(tag, "row" | "button" | "base_button"))
            && matches!(
                real("align_y").or_else(|| real("align")),
                None | Some("start" | "stretch")
            )
            && h.is_some_and(|v| {
                let min = |x: Value<'_>| {
                    x.number()
                        .is_some_and(|(n, u)| if u == "rem" { n > 0. } else { n >= 24. })
                };
                v.clamp().map_or_else(
                    || min(v),
                    |[lo, pref, _]| lo.is_some_and(min) || pref.is_some_and(min),
                )
            })
        {
            self.lint(
                id,
                "unaligned_sized_container",
                "center the label or icon vertically with align_y: .center",
            );
        }
        let empty_stretch_base = implicit
            && matches!(tag, "row" | "col" | "box" | "frame" | "spacer")
            && callee.is_none()
            && !sema::component::node_body_block(b, node)
                .and_then(|a| b.block(a))
                .is_some_and(|items| {
                    items.iter().any(|s| {
                        matches!(
                            s,
                            HirStmt::Node(_)
                                | HirStmt::Slot(_)
                                | HirStmt::Control(
                                    Control::If | Control::For | Control::Match | Control::IfLet,
                                    _
                                )
                        )
                    })
                });
        let mut empty_stretch_axes = [false; 2];
        for (i, slot) in empty_stretch_axes.iter_mut().enumerate() {
            let (fit, size) = if i == 0 {
                (parent.fits[0], sizes[0])
            } else {
                (parent.fits[1], sizes[1])
            };
            *slot = empty_stretch_base
                && (fit || i == 0 && tag == "spacer" && parent.auto_row)
                && size.is_some_and(|x| x.variants().any(stretch))
                && (tag == "spacer" || !sibling_support(b, parent));
        }
        let eff_parent_flex_main = if summary.is_portal {
            [0; 2]
        } else {
            parent.fr.flex_main_masks
        };
        let eff_parent_nowrap = if summary.is_portal {
            0
        } else {
            parent.fr.nowrap_mask
        };
        let root_get =
            |k: &str| sema::component::node_prop_expr(resolved.root_b, resolved.root_node, k);
        let child_fr = [Axis::X, Axis::Y].map(|axis| {
            fr_layout::child_fr_mask_on_axis(
                &resolved.tag,
                resolved.root_b,
                resolved.root_node,
                &root_get,
                resolved.root_owner,
                &resolved.styles,
                &resolved.env,
                axis,
                eff_parent_flex_main,
                self.lut,
                resolver,
            )
        });
        let mut unbounded_hits = [None; 2];
        if !summary.hidden
            && !parent.fr.hidden
            && !summary.is_contents
            && !summary.is_portal
            && parent.fr.has_parent
        {
            for (idx, axis) in [Axis::X, Axis::Y].into_iter().enumerate() {
                let p_flex_intr = axis.pick(parent.fr.flex_intrinsic_masks);
                if p_flex_intr == 0 {
                    continue;
                }
                let (child_fr_mask, fr_values) = match axis {
                    Axis::X => &child_fr[0],
                    Axis::Y => &child_fr[1],
                };
                if *child_fr_mask == 0 {
                    continue;
                }
                if let Some(pr) = &parent_resolved
                    && !fr_layout::masks_jointly_satisfiable(
                        &pr.styles,
                        p_flex_intr,
                        &resolved.styles,
                        *child_fr_mask,
                    )
                {
                    continue;
                }
                if let Some(pe) = axis.pick(parent.fr.size_exprs)
                    && !fr_values.is_empty()
                    && !fr_values.iter().any(|&(_, c_val)| {
                        fr_layout::correlated_intrinsic_fr(
                            self.owner,
                            b,
                            pe,
                            axis.pick(parent.fr.size_expr_parent_intrinsic),
                            &empty_owner_envs,
                            c_val,
                            &resolved.env,
                            self.lut,
                            resolver,
                            0,
                        )
                    })
                {
                    continue;
                }
                let cause = axis.pick(parent.fr.intrinsic_causes);
                if idx == 0 {
                    unbounded_hits[0] = Some((parent.fr.flex_kind, cause));
                } else {
                    unbounded_hits[1] = Some((parent.fr.flex_kind, cause));
                }
            }
        }
        // P1-4: Severity-aware deduplication with `empty_stretch_in_fit` so `deny`/`forbid`
        // on `unbounded_fr_in_intrinsic_flex` is never downgraded by `warn` on `empty_stretch_in_fit`.
        let empty_rank =
            fr_layout::lint_severity_rank(self.levels.effective_level("empty_stretch_in_fit"));
        let unbounded_rank = fr_layout::lint_severity_rank(
            self.levels
                .effective_level("unbounded_fr_in_intrinsic_flex"),
        );
        for axis in [Axis::X, Axis::Y] {
            let (es, uh) = match axis {
                Axis::X => (&mut empty_stretch_axes[0], &mut unbounded_hits[0]),
                Axis::Y => (&mut empty_stretch_axes[1], &mut unbounded_hits[1]),
            };
            if *es && uh.is_some() {
                if unbounded_rank > empty_rank {
                    *es = false;
                } else if empty_rank > 0 {
                    *uh = None;
                }
            }
        }
        if empty_stretch_axes[0] || empty_stretch_axes[1] {
            self.lint(
                id,
                "empty_stretch_in_fit",
                "a stretch child has no minimum or intrinsic sibling size inside this .fit parent",
            );
        }
        for (axis, hit) in [(Axis::X, unbounded_hits[0]), (Axis::Y, unbounded_hits[1])] {
            if let Some((flex_kind, cause)) = hit {
                let (msg, suggestion) =
                    fr_layout::unbounded_fr_diagnostic_text(flex_kind, axis, cause);
                if let Some(d) = Diagnostic::from_lint(
                    self.levels,
                    "unbounded_fr_in_intrinsic_flex",
                    self.path,
                    sema::checked_span(self.snapshot, self.owner, id),
                    msg,
                ) {
                    self.report.diagnostics.push(d.with_suggestion(&suggestion));
                }
            }
        }
        let eff_unclipped_fr_w =
            !summary.is_portal && !summary.hidden && !parent.fr.hidden && parent.fr.unclipped_fr_w;
        let child_fr_x_mask = child_fr[0].0;
        let flexible_row_text = eff_parent_flex_main[0] != 0 && child_fr_x_mask == u64::MAX;
        if tag == "text"
            && callee.is_none()
            && eff_unclipped_fr_w
            && !flexible_row_text
            && !fr_layout::text_has_safe_overflow_policy(
                self.owner,
                &resolved.styles,
                summary.clipped_x_mask,
                summary.overflow_wrap_anywhere_mask,
                &resolved.env,
                self.lut,
                resolver,
            )
            && !is_empty_text_literal(b, node, get("text"))
            && let Some(d) = Diagnostic::from_lint(
                self.levels,
                "unclipped_fr_text_overflow",
                self.path,
                sema::checked_span(self.snapshot, self.owner, id),
                "text inside an unclipped fractional-width flex item can overflow when the item shrinks below unbreakable word width",
            )
        {
            self.report.diagnostics.push(d.with_suggestion(
                "add truncate: true or overflow_wrap: .anywhere on the text, set overflow: .clip on the fractional container, add a positive min bound with clamp(min, 1fr, .unbounded), or use w: flex_fit(1)",
            ));
        }
        let is_text_leaf = matches!(resolved.tag.as_str(), "text" | "rich_text");
        let next_unclipped_fr_w = if summary.hidden || parent.fr.hidden {
            false
        } else if summary.is_contents {
            parent.fr.unclipped_fr_w
        } else if summary.is_portal || is_text_leaf || summary.clipped_x_mask == u64::MAX {
            false
        } else {
            let p_row_nowrap = eff_parent_flex_main[0] & eff_parent_nowrap;
            let unclipped_mask = child_fr_x_mask & !summary.clipped_x_mask;
            p_row_nowrap != 0
                && unclipped_mask != 0
                && parent_resolved.as_ref().is_none_or(|pr| {
                    fr_layout::masks_jointly_satisfiable(
                        &pr.styles,
                        p_row_nowrap,
                        &resolved.styles,
                        unclipped_mask,
                    )
                })
        };
        for (i, (k, fit)) in ["w", "h"].into_iter().zip(&mut fits).enumerate() {
            if *fit
                && (i == 0 && tag == "col" || i == 1 && tag == "row")
                && body_nodes(b, node).into_iter().any(|h| {
                    b.nodes()
                        .get(h)
                        .and_then(|n| sema::component::node_prop_expr(b, n, k))
                        .is_some_and(|e| {
                            branches(b, e).iter().all(|&e| {
                                definite(Value {
                                    owner: self.owner,
                                    b,
                                    e,
                                })
                            })
                        })
                })
            {
                *fit = false
            }
        }
        let ltr = styles
            .get("direction")
            .map_or(parent.ltr, |v| v.variants().all(|x| x.dot() == Some("ltr")))
            && !styles
                .props
                .iter()
                .any(|p| p.key == "direction" && p.mask != u64::MAX && p.val.dot() == Some("rtl"));
        if self.rtl && !ltr {
            for p in &styles.props {
                if p.val.owner != self.owner && rtl::physical_edge(p.val.b, p.key, p.val.e) {
                    self.lint(
                        id,
                        "physical_edge_in_rtl_project",
                        "use a logical start or end edge for this RTL layout",
                    );
                }
            }
        }
        let mut next_contexts = parent_contexts.clone();
        if callee.is_none() {
            fr_layout::collect_block_provides(
                u,
                self.owner,
                b,
                node.children,
                &empty_env,
                &parent_contexts,
                &mut next_contexts,
            );
        }
        let mut next_context_scope = parent.fr.context_scope;
        if next_contexts != parent_contexts {
            let idx = self.contexts.len();
            self.contexts.push(next_contexts);
            next_context_scope = Some(idx);
        }
        let mut next_fr = if summary.is_contents {
            let mut f = parent.fr;
            f.hidden |= summary.hidden;
            f.overflow_wrap_anywhere = summary.overflow_wrap_anywhere_mask == u64::MAX;
            f.context_scope = next_context_scope;
            f
        } else {
            FrContext {
                hidden: summary.hidden,
                has_parent: true,
                layout_parent_node: Some(id),
                flex_kind: summary.flex_kind,
                flex_main_masks: summary.flex_main_masks,
                nowrap_mask: summary.nowrap_mask,
                stretch_masks: summary.stretch_masks,
                intrinsic_masks: summary.intrinsic_masks,
                flex_intrinsic_masks: summary.flex_intrinsic_masks,
                intrinsic_causes: summary.intrinsic_causes,
                size_exprs: summary.size_exprs,
                size_expr_parent_intrinsic: summary.size_expr_parent_intrinsic,
                unclipped_fr_w: next_unclipped_fr_w,
                overflow_wrap_anywhere: summary.overflow_wrap_anywhere_mask == u64::MAX,
                context_scope: next_context_scope,
            }
        };
        if callee.is_some() {
            // Component calls do not leak lexical unclipped_fr_w into caller slot fills.
            next_fr.unclipped_fr_w = false;
            next_fr.size_exprs = [None; 2];
            if let Some(sym) = u.resolve(self.owner.file, &original)
                && let Some(call_site) = fr_layout::build_call_site_fr(
                    u,
                    self.owner,
                    b,
                    node,
                    &empty_env,
                    &parent_contexts,
                    None,
                    sym.owner,
                    parent.fr,
                    Some(id),
                    true,
                )
                && let Some(pos) = slot_placement(
                    u,
                    sym.owner,
                    "",
                    None,
                    Some(&call_site),
                    self.lut,
                    resolver,
                    0,
                )
            {
                next_fr = pos.fr;
                if pos.contexts != parent_contexts {
                    let idx = self.contexts.len();
                    self.contexts.push(pos.contexts);
                    next_fr.context_scope = Some(idx);
                } else {
                    next_fr.context_scope = parent.fr.context_scope;
                }
            }
        }
        Context {
            controller: parent.controller,
            blocked: parent.blocked || dot("hit") == Some("none"),
            ltr,
            stretch: real("align_x") == Some("stretch"),
            fr: next_fr,
            caller_parent_fr: parent.fr,
            caller: Some(id),
            ink: parent.ink,
            fill: None,
            popup: false,
            trigger: false,
            overlay_auto_opens: parent.overlay_auto_opens,
            repeated: parent.repeated,
            split: parent.split,
            portal: parent.portal,
            dynamic_theme: parent.dynamic_theme,
            disabled_ink: parent.disabled_ink,
            narrow,
            interactive: parent.interactive || owns || interactive && !explicit_trigger,
            parent: true,
            inline: tag == "row",
            role,
            scroll_ancestor: parent.scroll_ancestor || tag == "scroll_view",
            scroll_axis_horizontal,
            scroll,
            fits,
            auto_row,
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
                matches!(fold(expr), Some(V::Enum { ref name, .. }) if matches!(name.as_str(), "scroll" | "auto"))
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

    fn positional_projection(&self, e: ExprId) -> bool {
        if !matches!(self.b.exprs().get(e), Some(HirExpr::Field { .. })) {
            return false;
        }
        let Some(t) = self.inputs.typed.get(&self.owner) else {
            return false;
        };
        let Some(elem) = t.expr_type(e).and_then(|id| t.types.list_elem(id)) else {
            return false;
        };
        use sema::types::PrimitiveType as P;
        match t.types.get(elem) {
            sema::TypeKind::Primitive(P::Color) => true,
            sema::TypeKind::Nominal(def) if def.kind == sema::types::NominalKind::Struct => {
                def.members.iter().all(|(_, ty)| {
                    matches!(
                        ty.and_then(|id| t.types.as_primitive(id)),
                        Some(P::Number | P::Color | P::Ratio | P::Length)
                    )
                })
            }
            _ => false,
        }
    }
    pub(super) fn list_loop(&mut self, body: Block, parent: Context, resolver: &HirResolver<'_>) {
        let b = self.b;
        let stmts = b.block(body).unwrap_or_default();
        let mut patterns = stmts.iter().filter_map(|s| match *s {
            HirStmt::Pattern(p) => Some(p),
            _ => None,
        });
        let mut item_binders = Vec::new();
        if let Some(first_pat) = patterns.next() {
            let mut pat_stack = vec![first_pat];
            while let Some(pid) = pat_stack.pop() {
                match b.patterns().get(pid) {
                    Some(HirPattern::Bind(k)) => item_binders.push(*k),
                    Some(HirPattern::Named(_, sub)) => pat_stack.push(*sub),
                    Some(HirPattern::Tuple(block) | HirPattern::Alternative(block))
                    | Some(HirPattern::Variant(_, block, _)) => {
                        for stmt in b.block(*block).unwrap_or_default() {
                            if let HirStmt::Pattern(sub) = *stmt {
                                pat_stack.push(sub);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let index = patterns.next().and_then(|p| match b.patterns().get(p)? {
            HirPattern::Bind(k) => Some(*k),
            _ => None,
        });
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
        let is_index = |e| matches!(b.exprs().get(sema::unwrap_group(b, e)), Some(HirExpr::Ident(k)) if Some(*k) == index);
        let is_item = |e| matches!(b.exprs().get(sema::unwrap_group(b, e)), Some(HirExpr::Ident(k)) if item_binders.contains(k));
        if !matches!(expr, HirExpr::List(_))
            && !self.positional_projection(iterable)
            && key.is_none_or(|e| {
                branches(b, e).into_iter().all(|x| {
                    let nodes = descendants(b, x);
                    nodes.iter().copied().any(is_index) && !nodes.iter().copied().any(is_item)
                })
            })
        {
            self.lint(
                key.unwrap_or(iterable),
                "for_missing_stable_key",
                "key the loop by a stable item identity instead of its position",
            );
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
        if let Some(e) = key {
            self.row_identity(body, e, resolver);
        }
        let mut base = iterable;
        let mut field = false;
        for _ in 0..16 {
            match b.exprs().get(sema::unwrap_group(b, base)) {
                Some(&HirExpr::Ident(k))
                    if let Some(v) = b.text(k).and_then(|n| local_value(b, n)) =>
                {
                    base = v
                }
                Some(&HirExpr::Field { base: e, .. }) => {
                    field = true;
                    base = e
                }
                _ => break,
            }
        }
        if parent.scroll_ancestor
            && let Some(&HirExpr::Ident(sym)) = b.exprs().get(base)
            && let Some(name) = b.text(sym)
            && (!field
                && b.params()
                    .values()
                    .iter()
                    .any(|p| p.name == sym && p.default.is_none())
                && !self.wrapped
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
    match b.exprs().get(sema::unwrap_group(b, e)) {
        Some(HirExpr::List(list)) => list.len() <= 1,
        Some(HirExpr::Ternary {
            then_expr,
            else_expr,
            ..
        }) => check(*then_expr) && check(*else_expr),
        Some(HirExpr::Ident(sym)) => b
            .text(*sym)
            .and_then(|name| local_value(b, name))
            .is_some_and(check),
        _ => false,
    }
}

fn axes(axis: Option<&str>) -> [bool; 2] {
    [matches!(axis, Some("x" | "both")), axis != Some("x")]
}
fn definite(v: Value<'_>) -> bool {
    v.number()
        .is_some_and(|(_, u)| matches!(u, "dp" | "px" | "rem" | "vw" | "vh"))
}
fn stretch(v: Value<'_>) -> bool {
    v.dot() == Some("fill")
        || v.number().is_some_and(|(_, u)| u == "fr")
        || fr_layout::is_fr_call(v)
}
fn is_empty_text_literal(b: &BodyHir, node: &HirNode, text_prop: Option<ExprId>) -> bool {
    let Some(e) = first_arg(b, node).or(text_prop) else {
        return false;
    };
    match b.exprs().get(sema::unwrap_group(b, e)) {
        Some(HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) => b
            .text(*k)
            .and_then(sema::decode_literal_string)
            .is_some_and(|s| s.trim().is_empty()),
        _ => false,
    }
}
fn shrinkable(v: Value<'_>) -> bool {
    let mut work = vec![v];
    while let Some(value) = work.pop() {
        for v in value.variants() {
            if let Some([lo, mid, _]) = v.clamp() {
                let zero = lo.is_none_or(|lo| match lo.b.exprs().get(lo.e) {
                    Some(HirExpr::Call { args, .. }) => args
                        .get(lo.b.args())
                        .unwrap_or_default()
                        .iter()
                        .filter_map(arg_value)
                        .all(|e| numeric(lo.b, e).is_some_and(|(n, _)| n == 0.)),
                    _ => lo.number().is_some_and(|(n, _)| n == 0.),
                });
                if zero {
                    work.extend(mid);
                }
                continue;
            }
            let flex = match v.b.exprs().get(v.e) {
                Some(HirExpr::Call { callee, .. }) => {
                    sema::body_path_string(v.b, *callee).as_deref() == Some("flex_fit")
                }
                _ => false,
            };
            if stretch(v) || v.dot() == Some("auto") || flex {
                return true;
            }
        }
    }
    false
}
pub(super) fn fixed_height(v: Value<'_>) -> bool {
    let mut work = vec![v];
    while let Some(value) = work.pop() {
        for v in value.variants() {
            if definite(v) || stretch(v) {
                return true;
            }
            if let Some([lo, mid, hi]) = v.clamp() {
                if let (Some(lo), Some(hi)) = (lo, hi)
                    && lo.number().is_some()
                    && lo.number() == hi.number()
                {
                    return true;
                }
                work.extend(mid);
            }
        }
    }
    false
}
impl Walk<'_> {
    fn non_scaling(&self, v: Value<'_>, r: &mut HirResolver<'_>) -> bool {
        crate::hir::worklist::run(r, v, async |mut frame, v| {
            if let Some([lo, mid, hi]) = v.clamp() {
                if let (Some(lo), Some(hi)) = (lo, hi)
                    && lo.number().is_some()
                    && lo.number() == hi.number()
                    && frame.child(lo).await
                {
                    return true;
                }
                return if let Some(mid) = mid {
                    frame.child(mid).await
                } else {
                    false
                };
            }
            if let Some(&HirExpr::TokenRef(keys, n)) = v.b.exprs().get(v.e)
                && let Some(name) = sema::body_path_string(v.b, v.e)
                && let Some(sym) = frame.universe.resolve(v.owner.file, &name)
            {
                let key = keys
                    .get(v.b.names())
                    .unwrap_or_default()
                    .iter()
                    .skip(n as usize + 1)
                    .filter_map(|k| v.b.text(*k))
                    .collect::<Vec<_>>()
                    .join(".");
                if self.lut.tokens.iter().any(|((_, owner), values)| {
                    *owner == sym.owner
                        && values.iter().any(|(k, v)| {
                            k.trim_start_matches('.') == key
                                && matches!(
                                    v,
                                    V::Length {
                                        unit_tag: fret_loader::LEN_TAG_REM,
                                        ..
                                    }
                                )
                        })
                }) {
                    return false;
                }
            }
            matches!(
                frame.eval_const_expr(v.owner, v.b, v.e, &BTreeMap::new(), None),
                Some(V::Length {
                    unit_tag: fret_loader::LEN_TAG_DP | fret_loader::LEN_TAG_PX,
                    ..
                })
            )
        })
    }
}

pub(super) fn action_role(role: Option<&str>) -> bool {
    role.and_then(builtin_role).is_some()
        || matches!(
            role,
            Some(
                "link"
                    | "textarea"
                    | "menu_item_checkbox"
                    | "menu_item_radio"
                    | "menu_item"
                    | "option"
                    | "radio"
            )
        )
}
pub(super) fn component_action(
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
    fallback: bool,
    depth: u8,
) -> bool {
    if depth > 8 {
        return false;
    }
    // A facade can delegate interaction to a wrapped controller even when
    // every primitive inside the controller is a layout node with @wire.
    if let Some(controller) = u
        .component_contract(owner)
        .and_then(|contract| contract.wraps.as_ref())
        .and_then(|wraps| Controller::for_tag(&wraps.path))
        && matches!(
            controller,
            Controller::Button
                | Controller::HoldButton
                | Controller::Toggle
                | Controller::Switch
                | Controller::Checkbox
                | Controller::RadioGroup
                | Controller::CheckboxGroup
                | Controller::ToggleGroup
                | Controller::Rating
        )
    {
        return true;
    }
    let Some((_, _, b)) = u.body(owner) else {
        return false;
    };
    let mut stack = vec![b.root().fields];
    while let Some(a) = stack.pop() {
        for s in b.block(a).unwrap_or_default() {
            match *s {
                HirStmt::Node(h) => {
                    if let Some(n) = b.nodes().get(h) {
                        let tag = sema::nominal_name(b, n.tag).unwrap_or_default();
                        if action_role(Some(&tag))
                            || action_role(
                                sema::component::node_prop_expr(b, n, "role")
                                    .and_then(|e| sema::dot_member_name(b, e)),
                            )
                            || u.resolve(owner.file, &tag).is_some_and(|s| {
                                component_action(u, s.owner, body_nodes(b, n).is_empty(), depth + 1)
                            })
                        {
                            return true;
                        }
                        stack.push(n.children)
                    }
                }
                HirStmt::Control(_, inner) => stack.push(inner),
                HirStmt::Slot(h) if fallback => {
                    if let Some(slot) = b.slots().get(h) {
                        stack.push(slot.contract)
                    }
                }
                _ => {}
            }
        }
    }
    false
}
#[derive(Clone, Default)]
struct Placement {
    scroll: [bool; 2],
    interactive: bool,
    trigger: bool,
    fr: FrContext,
    contexts: ContextEnv,
}
#[allow(clippy::too_many_arguments)]
fn slot_placement<'a>(
    u: &sema::SemaUniverse<'a>,
    owner: OwnerId,
    name: &str,
    delegated: Option<&str>,
    call_site: Option<&CallSiteFr<'a>>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
    depth: u8,
) -> Option<Placement> {
    if depth >= 12 {
        return None;
    }
    let (_, _, b) = u.body(owner)?;
    let empty_env = ParamEnv::new();
    let cur_env = call_site.map_or(&empty_env, |c| &c.env);
    let init_contexts = call_site.map(|c| c.contexts.clone()).unwrap_or_default();
    type SlotCall<'b> = (OwnerId, Option<&'b str>, Option<CallSiteFr<'b>>);
    let mut stack: Vec<(Block, Placement, Option<SlotCall<'a>>, bool)> = vec![(
        b.root().fields,
        Placement {
            contexts: init_contexts,
            ..Placement::default()
        },
        None,
        true,
    )];
    while let Some((a, pos, call, at_root)) = stack.pop() {
        let mut block_contexts = pos.contexts.clone();
        fr_layout::collect_block_provides(
            u,
            owner,
            b,
            a,
            cur_env,
            &pos.contexts,
            &mut block_contexts,
        );
        for s in b.block(a)? {
            match *s {
                HirStmt::Node(id) => {
                    let n = b.nodes().get(id)?;
                    let orig_tag = sema::nominal_name(b, n.tag)?;
                    let eff = effective_node(u, owner, b, n);
                    let tag = eff.tag.as_str();
                    let styles = &eff.styles;
                    let mut next = pos.clone();
                    next.contexts = block_contexts.clone();
                    let dot = |k: &str| styles.get(k).and_then(Value::dot);
                    let is_contents = dot("display") == Some("contents");
                    if tag == "scroll_view" {
                        next.scroll = axes(dot("axis"))
                    } else if !is_contents {
                        next.scroll = [false; 2]
                    }
                    let parent_fr_for_n = if at_root && let Some(cs) = call_site {
                        cs.parent_fr
                    } else {
                        pos.fr
                    };
                    let inner_sym = u
                        .resolve(owner.file, &orig_tag)
                        .filter(|s| s.kind == ItemKind::Component);
                    let inner_call_site = inner_sym.as_ref().and_then(|sym| {
                        fr_layout::build_call_site_fr(
                            u,
                            owner,
                            b,
                            n,
                            cur_env,
                            &next.contexts,
                            call_site,
                            sym.owner,
                            parent_fr_for_n,
                            None,
                            false,
                        )
                    });
                    if let Some(sym) = inner_sym
                        && let Some(inner_pos) = slot_placement(
                            u,
                            sym.owner,
                            "",
                            None,
                            inner_call_site.as_ref(),
                            lut,
                            resolver,
                            depth + 1,
                        )
                    {
                        next.fr = inner_pos.fr;
                        next.contexts = inner_pos.contexts;
                        if tag == "scroll_view" {
                            next.scroll = inner_pos.scroll;
                        }
                    } else {
                        next.fr = fr_layout::step_slot_node_fr(
                            u,
                            owner,
                            b,
                            n,
                            call_site,
                            &next.contexts,
                            at_root,
                            pos.fr,
                            next.scroll,
                            lut,
                            resolver,
                        );
                    }
                    let part = b.block(n.children)?.iter().find_map(|s| {
                        if let HirStmt::Part(h) = *s {
                            b.parts().get(h)
                        } else {
                            None
                        }
                    });
                    let label = part.and_then(|p| b.text(p.name));
                    let inner = part.and_then(|p| p.inner).and_then(|k| b.text(k));
                    let action = assigned_action(
                        u.component_contract(owner)
                            .and_then(|c| c.wraps.as_ref())
                            .and_then(|w| Controller::for_tag(&w.path)),
                        wire_role(b, n),
                    ) || delegated.is_some() && label == delegated;
                    next.interactive |= action && inner.is_none()
                        || action_role(dot("role"))
                        || action_role(Some(&orig_tag));
                    // A part alias forwards ownership only when it is the action target.
                    let target = inner.filter(|_| action);
                    stack.push((
                        n.children,
                        next,
                        u.resolve(owner.file, &orig_tag)
                            .map(|s| (s.owner, target, inner_call_site)),
                        false,
                    ));
                }
                HirStmt::Forward(h) => {
                    let forward = b.forwards().get(h)?;
                    if forward.kind == ForwardKind::Slot
                        && forward
                            .effective_outer
                            .and_then(|k| b.text(k))
                            .unwrap_or_default()
                            == name
                        && let Some((callee, part, ref inner_cs)) = call
                    {
                        let slot = forward.inner.and_then(|k| b.text(k)).unwrap_or_default();
                        let mut placement = slot_placement(
                            u,
                            callee,
                            slot,
                            part,
                            inner_cs.as_ref(),
                            lut,
                            resolver,
                            depth + 1,
                        )?;
                        placement.interactive |= pos.interactive;
                        return Some(placement);
                    }
                }
                HirStmt::Control(Control::Fill(_), a) => {
                    let mut next = pos.clone();
                    next.contexts = block_contexts.clone();
                    if let Some((callee, inner, ref inner_cs)) = call
                        && let Some(p) = slot_placement(
                            u,
                            callee,
                            block_name(b, a).unwrap_or_default(),
                            inner,
                            inner_cs.as_ref(),
                            lut,
                            resolver,
                            depth + 1,
                        )
                    {
                        next = p;
                        next.interactive |= pos.interactive;
                    }
                    stack.push((a, next, None, false));
                }
                HirStmt::Control(_, a) => {
                    let mut next = pos.clone();
                    next.contexts = block_contexts.clone();
                    stack.push((a, next, call.clone(), at_root));
                }
                HirStmt::Slot(h)
                    if b.slots()
                        .get(h)?
                        .name
                        .and_then(|k| b.text(k))
                        .unwrap_or_default()
                        == name =>
                {
                    let mut next = pos.clone();
                    next.contexts = block_contexts;
                    next.trigger |= u
                        .component_contract(owner)
                        .and_then(|c| c.slots.get(name))
                        .is_some_and(|s| s.parts.contains("trigger"));
                    return Some(next);
                }
                _ => {}
            }
        }
    }
    None
}
impl Walk<'_> {
    pub(super) fn fill_context(
        &mut self,
        mut parent: Context,
        a: Block,
        r: &mut HirResolver<'_>,
    ) -> Context {
        let b = self.b;
        let Some(node) = parent.caller.and_then(|h| b.nodes().get(h)) else {
            return parent;
        };
        let tag = sema::nominal_name(b, node.tag).unwrap_or_default();
        let name = block_name(b, a).unwrap_or_default();
        parent.fill = Some(a);
        parent.popup = matches!(name, "popup" | "content")
            && matches!(
                tag.as_str(),
                "Overlay" | "Dialog" | "Popover" | "Menu" | "Popup"
            );
        let empty_env = ParamEnv::new();
        let caller_contexts = parent
            .caller_parent_fr
            .context_scope
            .and_then(|idx| self.contexts.get(idx))
            .cloned()
            .unwrap_or_default();
        if let Some(sym) = r.universe.resolve(self.owner.file, &tag)
            && let Some(call_site) = fr_layout::build_call_site_fr(
                r.universe,
                self.owner,
                b,
                node,
                &empty_env,
                &caller_contexts,
                None,
                sym.owner,
                parent.caller_parent_fr,
                parent.caller,
                true,
            )
            && let Some(p) = slot_placement(
                r.universe,
                sym.owner,
                name,
                None,
                Some(&call_site),
                self.lut,
                r,
                0,
            )
        {
            parent.interactive = p.interactive || parent.role.is_some() && parent.interactive;
            if parent.interactive {
                parent.role = None;
            }
            parent.trigger = p.trigger;
            parent.scroll = p.scroll;
            parent.fr = p.fr;
            if p.contexts != caller_contexts {
                let idx = self.contexts.len();
                self.contexts.push(p.contexts);
                parent.fr.context_scope = Some(idx);
            } else {
                parent.fr.context_scope = parent.caller_parent_fr.context_scope;
            }
        }
        parent
    }
}

fn assigned_action(controller: Option<Controller>, part: Option<&str>) -> bool {
    use Controller::*;
    matches!(
        (controller, part),
        (
            Some(Button | HoldButton | Toggle | Switch | Checkbox | InputCapture),
            Some("trigger")
        ) | (Some(CheckboxGroup | RadioGroup | ToggleGroup), Some("item"))
    )
}

fn sibling_support(b: &BodyHir, parent: Context) -> bool {
    parent
        .caller
        .and_then(|h| b.nodes().get(h))
        .and_then(|n| sema::component::node_body_block(b, n))
        .and_then(|a| b.block(a))
        .is_some_and(|items| {
            items.iter().any(|s| match *s {
                HirStmt::Slot(_)
                | HirStmt::Control(
                    Control::For | Control::If | Control::IfLet | Control::Match,
                    _,
                ) => true,
                HirStmt::Node(h) => b.nodes().get(h).is_some_and(|n| {
                    !sema::component::node_has_directive(
                        b,
                        n,
                        fret_syntax::BuiltinDirective::Portal,
                    ) && (matches!(
                        sema::nominal_name(b, n.tag).as_deref(),
                        Some("text" | "rich_text" | "icon" | "image")
                    ) || !body_nodes(b, n).is_empty())
                }),
                _ => false,
            })
        })
}
