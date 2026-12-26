use super::design_tokens::transparent;
use super::sizing::{SkinValue, inline_property, resting_property};
use super::{
    AstNode, BTreeSet, BuiltinDirective, Controller, Expr, Layout, Lints, Source, SyntaxNode, ast,
    component_call, component_root, decorative, dot, has_directive, is_false, literal, name,
    native_controller, text_layout,
};

fn owner(node: &ast::Node) -> Option<ast::Component> {
    std::iter::successors(node.syntax().parent(), |ancestor| ancestor.parent())
        .cloned()
        .find_map(ast::Component::cast)
}

fn overlay(tag: &str) -> bool {
    matches!(
        tag.rsplit("::").next(),
        Some(
            "Modal"
                | "modal"
                | "Dialog"
                | "dialog"
                | "AlertDialog"
                | "alert_dialog"
                | "CommandPalette"
                | "command_palette"
                | "Sheet"
                | "sheet"
                | "Drawer"
                | "drawer"
        )
    )
}

fn portal(node: &ast::Node) -> bool {
    has_directive(node, BuiltinDirective::Portal)
        || has_directive(node, BuiltinDirective::PortalHost)
}

fn is_overlay_component(
    source: Source<'_>,
    component: &ast::Component,
    visited: &mut BTreeSet<(usize, u32)>,
) -> bool {
    if !visited.insert(source.at(component.syntax())) {
        return false;
    }
    if component.name().map(name).is_some_and(|n| overlay(&n)) {
        return true;
    }
    if component
        .wraps()
        .and_then(|wraps| wraps.controller())
        .map(name)
        .is_some_and(|controller| overlay(&controller))
    {
        return true;
    }
    if native_controller(component) == Some(Controller::CommandPalette) {
        return true;
    }
    if let Some(root) = component_root(component) {
        if portal(&root) {
            return false;
        }
        if let Some((next_source, next_comp)) = component_call(source, &root) {
            return is_overlay_component(next_source, &next_comp, visited);
        }
        if root.name().map(name).is_some_and(|tag| overlay(&tag)) {
            return true;
        }
    }
    false
}

fn pane(
    source: Source<'_>,
    node: &ast::Node,
    backdrop: bool,
    callee: Option<&ast::Component>,
) -> bool {
    if portal(node) {
        return false;
    }
    let mut surface = false;
    for ancestor in std::iter::successors(node.syntax().parent(), |parent| parent.parent())
        .cloned()
        .filter_map(ast::Node::cast)
    {
        let tag = ancestor.name().map(name).unwrap_or_default();
        if portal(&ancestor)
            || overlay(&tag)
            || matches!(
                Controller::for_tag(&tag),
                Some(Controller::Overlay | Controller::EdgeOverlay)
            )
            || tag.ends_with("Overlay")
            || component_call(source, &ancestor).is_some_and(|(anc_source, anc_comp)| {
                is_overlay_component(anc_source, &anc_comp, &mut BTreeSet::new())
            })
        {
            return false;
        }
        surface |=
            matches!(tag.as_str(), "row" | "frame" | "box" | "split_pane") || pane_name(&tag);
    }
    let Some(component) = owner(node).and_then(|component| component.name()).map(name) else {
        return false;
    };
    let pane_root = pane_name(&component);
    if !pane_root && callee.is_some_and(|component| wired_trigger(node, component)) {
        return false;
    }
    !overlay(&component)
        && !component.ends_with("Overlay")
        && (surface || pane_root || backdrop && !component.ends_with("App"))
}

fn wired_trigger(call: &ast::Node, component: &ast::Component) -> bool {
    let outside_content = |syntax: &SyntaxNode| {
        !std::iter::successors(syntax.parent(), |parent| parent.parent())
            .cloned()
            .filter_map(ast::Node::cast)
            // A root may re-export a sibling's content part. Only a physical
            // content ancestor puts the trigger inside the overlay.
            .any(|parent| {
                matches!(
                    super::named_part(&parent, "content"),
                    Some(super::InteractivePart::Root)
                )
            })
    };
    let filled = call.body().is_some_and(|body| {
        body.syntax()
            .children()
            .filter_map(ast::FillSlot::cast)
            .any(|fill| {
                super::key(fill.name()).as_deref() == Some("trigger")
                    && fill
                        .syntax()
                        .descendants()
                        .any(|child| ast::Node::cast(child).is_some())
            })
    });
    component.syntax().descendants().any(|child| {
        if let Some(node) = ast::Node::cast(child.clone()) {
            node.parts()
                .any(|part| super::key(part.name()).as_deref() == Some("trigger"))
                && outside_content(node.syntax())
        } else if let Some(slot) = ast::Slot::cast(child) {
            filled
                && super::key(slot.key()).as_deref() == Some("trigger")
                && outside_content(slot.syntax())
        } else {
            false
        }
    })
}

fn pane_name(tag: &str) -> bool {
    ["Pane", "Panel", "Dock"]
        .iter()
        .any(|part| tag.contains(part))
}

fn dismiss_backdrop(source: Source<'_>, node: &ast::Node) -> bool {
    let fill = |axis_key| match resting_property(source, node, &[axis_key, "size"]) {
        Some(SkinValue::Value((_, expr))) => dot(&expr).as_deref() == Some("fill"),
        _ => false,
    };
    fill("w")
        && fill("h")
        && node
            .items()
            .filter_map(|item| ast::On::cast(item.syntax().clone()))
            .any(|on| {
                on.event()
                    .and_then(|event| event.identifier())
                    .is_some_and(|event| event.text() == "press")
            })
        && inline_property(node, &["bg", "scrim", "scrim_color"]).is_some_and(|paint| {
            transparent(source, &paint)
                || paint.syntax().text().contains("scrim")
                || literal(&paint).is_some_and(|color| {
                    let hex = color.text();
                    hex.starts_with('#')
                        && (hex.len() == 5 && !hex.ends_with(['f', 'F'])
                            || hex.len() == 9 && !hex.to_ascii_lowercase().ends_with("ff"))
                })
        })
}

fn button(controller: Option<Controller>) -> bool {
    matches!(
        controller,
        Some(Controller::Button | Controller::HoldButton | Controller::Toggle)
    )
}

fn forwarded_label(node: &ast::Node) -> bool {
    node.actuals()
        .is_some_and(|args| args.spreads().next().is_some())
        && owner(node)
            .and_then(|component| component.parameters())
            .is_some_and(|params| {
                params
                    .parameters()
                    .filter_map(|param| param.root_capabilities())
                    .any(|caps| caps.capabilities().any(|cap| name(cap) == "A11y"))
            })
}

fn is_empty_string_literal(expr: &Expr) -> bool {
    literal(expr).is_some_and(|token| {
        fret_syntax::decode_string_literal(token.text()).is_some_and(|text| text.is_empty())
    })
}

fn labelled(node: &ast::Node) -> bool {
    inline_property(
        node,
        &[
            "label",
            "a11y_label",
            "aria_label",
            "labelled_by",
            "aria_labelled_by",
            "aria_labelledby",
        ],
    )
    .is_some_and(|value| {
        !literal(&value).is_some_and(|token| token.text() == "null")
            && !is_empty_string_literal(&value)
    })
}

fn hidden_or_decorative(node: &ast::Node, stop_at: &SyntaxNode) -> bool {
    if decorative(node) || is_false(inline_property(node, &["visible"])) {
        return true;
    }
    let stop_range = stop_at.range();
    for ancestor in std::iter::successors(node.syntax().parent(), |p| p.parent()) {
        if ancestor.range() == stop_range {
            break;
        }
        if let Some(parent_node) = ast::Node::cast(ancestor.clone())
            && (decorative(&parent_node) || is_false(inline_property(&parent_node, &["visible"])))
        {
            return true;
        }
    }
    false
}

fn is_visible_text_label(child: &ast::Node, stop_at: &SyntaxNode) -> bool {
    let tag = child.name().map(name).unwrap_or_default();
    matches!(tag.as_str(), "text" | "rich_text")
        && !hidden_or_decorative(child, stop_at)
        && text_layout::text_value(child).is_some_and(|expr| !is_empty_string_literal(&expr))
}

pub(super) fn has_content(node: &ast::Node) -> bool {
    node.syntax().descendants().skip(1).any(|child| {
        if ast::Slot::cast(child.clone()).is_some() {
            return true;
        }
        let Some(child) = ast::Node::cast(child) else {
            return false;
        };
        let tag = child.name().map(name).unwrap_or_default();
        if Controller::for_tag(&tag).is_some()
            || super::named_part(&child, "trigger").is_some() && labelled(&child)
        {
            return true;
        }
        is_visible_text_label(&child, node.syntax())
    })
}

fn root_has_visible_label(root: &ast::Node) -> bool {
    root.syntax()
        .descendants()
        .filter_map(ast::Node::cast)
        .any(|child| {
            is_visible_text_label(&child, root.syntax())
                || super::named_part(&child, "trigger").is_some() && labelled(&child)
        })
}

fn missing_label(
    node: &ast::Node,
    tag: &str,
    callee: Option<&(Source<'_>, ast::Component)>,
    layout: &Layout<'_>,
) -> bool {
    if layout.context.interactive_ancestor
        || labelled(node)
        || forwarded_label(node)
        || has_content(node)
    {
        return false;
    }
    let Some((mut cur_source, mut cur_comp)) = callee.cloned() else {
        let control = Controller::for_tag(tag).or(layout.location.wrapped_root);
        return button(control);
    };
    let mut visited = BTreeSet::new();
    let mut control = None;
    let mut accepts_caller_label = false;
    while visited.insert(cur_source.at(cur_comp.syntax())) {
        if control.is_none() {
            control = native_controller(&cur_comp);
        }
        let Some(root) = component_root(&cur_comp) else {
            return false;
        };
        if labelled(&root) || root_has_visible_label(&root) {
            return false;
        }
        let hop_forwards = forwarded_label(&root)
            || root
                .syntax()
                .descendants()
                .any(|child| ast::Slot::cast(child).is_some());
        if !hop_forwards {
            return false;
        }
        accepts_caller_label = true;
        if let Some((next_source, next_comp)) = component_call(cur_source, &root) {
            cur_source = next_source;
            cur_comp = next_comp;
            continue;
        }
        if control.is_none() {
            control = root.name().and_then(|n| Controller::for_tag(&name(n)));
        }
        break;
    }
    accepts_caller_label && button(control)
}

impl Lints<'_, '_> {
    pub(super) fn check_surface(
        &mut self,
        node: &ast::Node,
        tag: &str,
        layout: &Layout<'_>,
        callee: Option<&(Source<'_>, ast::Component)>,
    ) {
        let callee_comp = callee.map(|(_, component)| component);
        if let Some(parent) = layout.parent
            && !matches!(
                layout.enclosing_controller,
                Some(Controller::Overlay | Controller::EdgeOverlay | Controller::CommandPalette)
            )
        {
            let backdrop = parent.node.name().map(name).as_deref() == Some("stack")
                && dismiss_backdrop(self.source, node);
            let overlay_target = overlay(tag)
                || callee.is_some_and(|(callee_source, component)| {
                    is_overlay_component(*callee_source, component, &mut BTreeSet::new())
                });
            if (backdrop || overlay_target) && pane(self.source, node, backdrop, callee_comp) {
                self.emit(
                    "overlay_in_pane_surface",
                    node.syntax(),
                    "move this overlay or dismiss backdrop to an overlay root or @portal",
                );
            }
        }
        if missing_label(node, tag, callee, layout) {
            self.emit(
                "icon_only_control_missing_a11y_label",
                node.syntax(),
                "give this control visible text, a11y_label or a labelled_by relation",
            );
        }
    }
}
