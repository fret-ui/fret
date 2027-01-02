//! Feasible sibling placements in a frame control.
use super::*;
#[derive(Default)]
struct Children {
    possible: Vec<([Option<String>; 2], bool)>,
    stacked: bool,
}
impl Children {
    fn merge(&mut self, other: Self, siblings: bool) {
        self.stacked |= other.stacked
            || siblings
                && self.possible.iter().any(|(a, x)| {
                    other.possible.iter().any(|(b, y)| {
                        !(*x && *y)
                            && a.iter()
                                .zip(b)
                                .all(|(a, b)| a.is_none() || b.is_none() || a == b)
                    })
                });
        self.possible.extend(other.possible);
    }
}
struct Frame<'a> {
    b: &'a BodyHir,
    owner: OwnerId,
    u: &'a sema::SemaUniverse<'a>,
    control: Controller,
    single: bool,
    viewport: bool,
}
impl Frame<'_> {
    fn flow(&self, block: Block, alternatives: bool) -> Children {
        crate::hir::worklist::run(
            &mut (),
            (block, alternatives),
            async |mut frame, (block, alternatives)| {
                let mut out = Children::default();
                let b = self.b;
                for &s in b.block(block).unwrap_or_default() {
                    let child = match s {
                        HirStmt::Node(h) => {
                            let Some(n) = b.nodes().get(h) else { continue };
                            let p = wire_role(b, n).or_else(|| {
                                let tag = sema::nominal_name(b, n.tag)?;
                                let owner = self.u.resolve(self.owner.file, &tag)?.owner;
                                Some(
                                    self.u
                                        .component_contract(owner)?
                                        .wraps
                                        .as_ref()?
                                        .wire_role?
                                        .spec()?
                                        .name,
                                )
                            });
                            use Controller::*;
                            if matches!(
                                (self.control, p),
                                (Slider, Some("thumb" | "fill"))
                                    | (ScrollBar, Some("thumb"))
                                    | (Select | Combobox | Autocomplete, Some("content"))
                                    | (
                                        Sortable,
                                        Some("sortable_overlay" | "sortable_drop_indicator")
                                    )
                            ) || self.viewport && p == Some("track")
                                || self.control == ScrollArea
                                    && p.is_some_and(|k| {
                                        k.ends_with("_thumb") || k.ends_with("_track")
                                    })
                            {
                                continue;
                            }
                            let exclusive = matches!(
                                (self.control, p),
                                (Tabs, Some("panel")) | (Combobox, Some("loading" | "empty"))
                            ) || self.single && p == Some("slide");
                            let styles = Styles::collect(
                                self.u,
                                self.owner,
                                b,
                                n.children,
                                sema::component::node_prop_expr(b, n, "skin"),
                            );
                            let dot = |k: &str| styles.get(k).and_then(Value::dot);
                            if dot("display") == Some("none")
                                || styles.props.iter().any(|p| {
                                    matches!(
                                        p.key,
                                        "anchor"
                                            | "position"
                                            | "x"
                                            | "y"
                                            | "offset_inline"
                                            | "offset_block"
                                    ) || p.key.starts_with("inset")
                                })
                                || [
                                    fret_syntax::BuiltinDirective::Portal,
                                    fret_syntax::BuiltinDirective::AnchorTo,
                                ]
                                .iter()
                                .any(|&d| sema::component::node_has_directive(b, n, d))
                            {
                                continue;
                            }
                            if dot("display") == Some("contents") {
                                frame.child((n.children, false)).await
                            } else {
                                let pos = ["self_align_x", "self_align_y"].map(|k| {
                                    dot(k)
                                        .or_else(|| {
                                            if k == "self_align_y" {
                                                dot("self_cross_align")
                                                    .or_else(|| dot("self_align"))
                                            } else {
                                                None
                                            }
                                        })
                                        .filter(|d| matches!(*d, "start" | "center" | "end"))
                                        .map(str::to_owned)
                                });
                                Children {
                                    possible: vec![(pos, exclusive)],
                                    stacked: false,
                                }
                            }
                        }
                        HirStmt::Control(Control::For, a) => {
                            let mut children = frame.child((a, false)).await;
                            // The source block stores the iterable before the optional key.
                            let iterable = b.block(a).unwrap_or_default().iter().find_map(|s| {
                                let HirStmt::Control(Control::Source, z) = *s else {
                                    return None;
                                };
                                b.block(z)?.iter().find_map(|s| match *s {
                                    HirStmt::Expr(e) => b.exprs().get(sema::unwrap_group(b, e)),
                                    _ => None,
                                })
                            });
                            let single =
                                matches!(iterable,Some(HirExpr::List(args)) if args.len()<=1);
                            children.stacked |=
                                !single && children.possible.iter().any(|(_, x)| !*x);
                            children
                        }
                        HirStmt::Control(c, a) => {
                            frame
                                .child((
                                    a,
                                    matches!(c, Control::If | Control::IfLet | Control::Match),
                                ))
                                .await
                        }
                        _ => continue,
                    };
                    out.merge(child, !alternatives);
                    if out.stacked {
                        break;
                    }
                }
                out
            },
        )
    }
}
impl Walk<'_> {
    pub(super) fn frame(&mut self, id: NodeId, tag: &str, n: &HirNode, r: &HirResolver<'_>) {
        use Controller::*;
        let Some(control) = Controller::for_node_tag(tag) else {
            return;
        };
        if matches!(
            control,
            MenuBar
                | ToastViewport
                | SplitPane
                | ResizablePanelGroup
                | Menu
                | Overlay
                | HoverOverlay
                | EdgeOverlay
                | RadialMenu
        ) {
            return;
        }
        let b = self.b;
        let Some(a) = sema::component::node_body_block(b, n) else {
            return;
        };
        let single = control == Carousel
            && sema::component::node_prop_expr(b, n, "slides_per_page")
                .and_then(|e| numeric(b, e))
                .is_none_or(|(n, _)| n == 1.);
        let viewport = control == ScrollBar
            && body_nodes(b, n)
                .iter()
                .any(|&h| b.nodes().get(h).and_then(|n| wire_role(b, n)) == Some("viewport"));
        let frame = Frame {
            b,
            owner: self.owner,
            u: r.universe,
            control,
            single,
            viewport,
        };
        if frame.flow(a, false).stacked
            && let Some(d) = Diagnostic::from_lint(
                self.levels,
                "stacked_frame_control_children",
                self.path,
                sema::checked_span(self.snapshot, self.owner, id),
                format!("unpositioned children of `{tag}` share one frame cell"),
            )
        {
            self.report.diagnostics.push(d.with_suggestion(
                "wrap the children in `row` or `col`, or position them explicitly",
            ));
        }
    }
}
