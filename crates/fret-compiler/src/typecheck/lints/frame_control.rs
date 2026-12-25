//! Effective children of a native control that share its default Frame cell.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use super::sizing::{SkinValue, resting_property};
use super::{
    AstNode, BuiltinDirective, Controller, Expr, K, Lints, Source, SyntaxNode, ast, branches, dot,
    has_directive, key, measure, name, ungroup,
};
use crate::typecheck::structure::parent_nodes;

const POSITIONING: &[&str] = &[
    "anchor",
    "offset_x",
    "offset_y",
    "inset",
    "inset_start",
    "inset_end",
    "inset_top",
    "inset_bottom",
    "left",
    "right",
    "top",
    "bottom",
    "x",
    "y",
    "position",
];

fn resting_keyword(source: Source<'_>, node: &ast::Node, properties: &[&str]) -> Option<String> {
    match resting_property(source, node, properties)? {
        SkinValue::Value((_, value)) => dot(&value),
        SkinValue::Unknown => None,
    }
}

fn uses_frame(control: Controller) -> bool {
    use Controller::*;
    match control {
        // The runtime starts MenuBar and ToastViewport in Row and Col respectively.
        // Split controls project their own linear topology.
        MenuBar | ToastViewport | SplitPane | ResizablePanelGroup => false,
        // These controls deliberately place their surfaces in layers.
        Menu | Overlay | EdgeOverlay | RadialMenu => false,
        Button | HoldButton | TextEdit | Toggle | Switch | Checkbox | CheckboxGroup
        | RadioGroup | ToggleGroup | Toolbar | Field | Fieldset | Form | PinInput | Rating
        | Slider | DragNumber | Meter | ScrollBar | ScrollArea | Listbox | Select | Combobox
        | Autocomplete | CommandPalette | Collapsible | Accordion | Tabs | MenuItem
        | MenuItemCheckbox | MenuItemRadio | TreeView | Carousel | Typewriter | SlotTransfer
        | Sortable | InputCapture => true,
    }
}

fn has_part(node: &ast::Node, names: &[&str]) -> bool {
    node.parts()
        .any(|part| key(part.name()).is_some_and(|name| names.contains(&name.as_str())))
}

fn has_viewport(node: &ast::Node) -> bool {
    node.body().is_some_and(|body| {
        body.syntax()
            .descendants()
            .filter_map(ast::Node::cast)
            .any(|child| {
                has_part(&child, &["viewport"])
                    && parent_nodes(child.syntax())
                        .take_while(|parent| parent.syntax().range() != node.syntax().range())
                        .all(|parent| {
                            parent
                                .name()
                                .and_then(|tag| Controller::for_tag(&name(tag)))
                                .is_none()
                        })
            })
    })
}

fn single_slide(source: Source<'_>, node: &ast::Node) -> bool {
    match resting_property(source, node, &["slides_per_page"]) {
        None => true,
        Some(SkinValue::Value((origin, value))) => measure(origin, &value) == Some((1.0, "")),
        Some(SkinValue::Unknown) => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Alignment {
    Start,
    Center,
    End,
    Stretch,
    Baseline,
}

impl Alignment {
    fn of(source: Source<'_>, node: &ast::Node, properties: &[&str]) -> Option<Self> {
        Some(match resting_keyword(source, node, properties)?.as_str() {
            "start" => Self::Start,
            "center" => Self::Center,
            "end" => Self::End,
            "stretch" => Self::Stretch,
            "baseline" => Self::Baseline,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Placement {
    align: [Option<Alignment>; 2],
    exclusive: bool,
}

impl Placement {
    fn stacks_with(self, other: Self) -> bool {
        !(self.exclusive && other.exclusive
            || self
                .align
                .into_iter()
                .zip(other.align)
                .any(|(a, b)| matches!((a, b), (Some(a), Some(b)) if a != b)))
    }
}

#[derive(Default)]
struct Children {
    // Every placement that can occur in this subtree. Cross-branch pairs are
    // only considered when joined with siblings or another loop iteration.
    possible: BTreeSet<Placement>,
    stacked: bool,
}

impl Children {
    fn merge(&mut self, other: Self, siblings: bool) {
        self.stacked |= other.stacked
            || siblings
                && self
                    .possible
                    .iter()
                    .any(|left| other.possible.iter().any(|right| left.stacks_with(*right)));
        self.possible.extend(other.possible);
    }
}

struct FrameChildren<'a> {
    source: Source<'a>,
    positioned_parts: &'static [&'static str],
    exclusive_parts: &'static [&'static str],
}

impl FrameChildren<'_> {
    fn node(&self, child: &ast::Node) -> Children {
        if has_directive(child, BuiltinDirective::Portal)
            || has_directive(child, BuiltinDirective::AnchorTo)
        {
            return Children::default();
        }
        let exclusive = has_part(child, self.exclusive_parts);
        match resting_keyword(self.source, child, &["display"]).as_deref() {
            Some("none") => return Children::default(),
            Some("contents") => {
                let mut children = child
                    .body()
                    .map_or_else(Children::default, |body| self.flow(body.syntax()));
                if exclusive {
                    children.possible = children
                        .possible
                        .into_iter()
                        .map(|placement| Placement {
                            exclusive: true,
                            ..placement
                        })
                        .collect();
                }
                return children;
            }
            _ => {}
        }
        if has_part(child, self.positioned_parts)
            || resting_property(self.source, child, POSITIONING).is_some()
        {
            return Children::default();
        }
        Children {
            possible: BTreeSet::from([Placement {
                align: [
                    Alignment::of(self.source, child, &["self_align_x"]),
                    Alignment::of(
                        self.source,
                        child,
                        &["self_align_y", "self_cross_align", "self_align"],
                    ),
                ],
                exclusive,
            }]),
            stacked: false,
        }
    }

    fn flow(&self, syntax: &SyntaxNode) -> Children {
        let (items, siblings) = match syntax.kind() {
            K::Node => {
                return ast::Node::cast(syntax.clone())
                    .map_or_else(Children::default, |node| self.node(&node));
            }
            K::ForNode => return self.repeated(syntax),
            K::IfNode | K::MatchNode => (branches(syntax).flatten().collect(), false),
            K::Body | K::NodeBody => (syntax.children().collect::<Vec<_>>(), true),
            _ => return Children::default(),
        };
        let mut children = Children::default();
        for item in items {
            children.merge(self.flow(&item), siblings);
            if children.stacked {
                break;
            }
        }
        children
    }

    fn repeated(&self, syntax: &SyntaxNode) -> Children {
        let Some(node) = ast::ForNode::cast(syntax.clone()) else {
            return Children::default();
        };
        let length = match node.source().and_then(|source| ungroup(source.iterable()?)) {
            Some(Expr::List(list)) if list.spreads().next().is_none() => {
                list.elements().take(2).count()
            }
            _ => 2,
        };
        let Some(body) = node.body().filter(|_| length != 0) else {
            return Children::default();
        };
        let mut children = self.flow(body.syntax());
        // A non-exclusive placement can recur and stack with itself.
        children.stacked |= length > 1 && children.possible.iter().any(|child| !child.exclusive);
        children
    }
}

impl Lints<'_, '_> {
    pub(super) fn frame_control_children(&mut self, node: &ast::Node, tag: &str) {
        let Some(control) = Controller::for_tag(tag).filter(|control| uses_frame(*control)) else {
            return;
        };
        if matches!(
            resting_keyword(self.source, node, &["display"]).as_deref(),
            Some("none" | "contents")
        ) {
            return;
        }
        let layout = FrameChildren {
            source: self.source,
            positioned_parts: match control {
                Controller::Slider => &["thumb", "fill"],
                Controller::ScrollBar if has_viewport(node) => &["thumb", "track"],
                Controller::ScrollBar => &["thumb"],
                Controller::ScrollArea => &[
                    "horizontal_track",
                    "horizontal_thumb",
                    "vertical_track",
                    "vertical_thumb",
                ],
                // These collections mount content as a floating layer when open.
                Controller::Select | Controller::Combobox | Controller::Autocomplete => {
                    &["content"]
                }
                Controller::Sortable => &["sortable_overlay", "sortable_drop_indicator"],
                _ => &[],
            },
            exclusive_parts: match control {
                Controller::Carousel if single_slide(self.source, node) => &["slide"],
                Controller::Tabs => &["panel"],
                Controller::Combobox => &["loading", "empty"],
                _ => &[],
            },
        };
        if node
            .body()
            .is_some_and(|body| layout.flow(body.syntax()).stacked)
            && let Some(diagnostic) = self.diagnostic(
                "stacked_frame_control_children",
                node.syntax(),
                format!("unpositioned children of `{tag}` share one frame cell"),
            )
        {
            self.diagnostics.push(diagnostic.with_suggestion(
                "wrap the children in `row` or `col`, or position them explicitly",
            ));
        }
    }
}
