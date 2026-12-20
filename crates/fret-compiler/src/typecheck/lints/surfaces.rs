use super::design_tokens::transparent;
use super::sizing::inline_property;
use super::{
    AstNode, BuiltinDirective, Controller, Layout, Lints, Source, ast, component_root, decorative,
    dot, has_directive, is_false, literal, name, native_controller, text_layout,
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

fn pane(node: &ast::Node, backdrop: bool, callee: Option<&ast::Component>) -> bool {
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
            || matches!(Controller::for_tag(&tag), Some(Controller::Overlay))
            || tag.ends_with("Overlay")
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
    if !pane_root
        && callee.is_some_and(|component| {
            component
                .syntax()
                .descendants()
                .filter_map(ast::Node::cast)
                .any(|child| super::named_part(&child, "trigger").is_some())
        })
    {
        return false;
    }
    !overlay(&component)
        && !component.ends_with("Overlay")
        && (surface || pane_root || backdrop && !component.ends_with("App"))
}

fn pane_name(tag: &str) -> bool {
    ["Pane", "Panel", "Dock"]
        .iter()
        .any(|part| tag.contains(part))
}

fn dismiss_backdrop(source: Source<'_>, node: &ast::Node) -> bool {
    let fill = |key| {
        inline_property(node, &[key])
            .as_ref()
            .and_then(dot)
            .as_deref()
            == Some("fill")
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
        !literal(&value).is_some_and(|token| matches!(token.text(), "null" | "\"\""))
    })
}

fn has_content(node: &ast::Node) -> bool {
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
        matches!(tag.as_str(), "text" | "rich_text")
            && !decorative(&child)
            && !is_false(inline_property(&child, &["visible"]))
            && !text_layout::text_value(&child)
                .and_then(|expr| literal(&expr))
                .is_some_and(|token| token.text() == "\"\"")
    })
}

fn missing_label(
    node: &ast::Node,
    tag: &str,
    callee: Option<&ast::Component>,
    layout: &Layout<'_>,
) -> bool {
    let root = callee.and_then(component_root);
    let control = if let Some(component) = callee {
        native_controller(component).or_else(|| Controller::for_tag(&name(root.as_ref()?.name()?)))
    } else {
        Controller::for_tag(tag).or(layout.location.wrapped_root)
    };
    if !button(control)
        || layout.context.interactive_ancestor
        || labelled(node)
        || forwarded_label(node)
        || has_content(node)
    {
        return false;
    }
    if let Some(root) = root {
        if labelled(&root)
            || !forwarded_label(&root)
                && !root
                    .syntax()
                    .descendants()
                    .any(|child| ast::Slot::cast(child).is_some())
        {
            return false;
        }
        if root
            .syntax()
            .descendants()
            .filter_map(ast::Node::cast)
            .any(|child| {
                child.name().map(name).as_deref() == Some("text")
                    || super::named_part(&child, "trigger").is_some() && labelled(&child)
            })
        {
            return false;
        }
    }
    true
}

impl Lints<'_, '_> {
    pub(super) fn check_surface(
        &mut self,
        node: &ast::Node,
        tag: &str,
        layout: &Layout<'_>,
        callee: Option<&(Source<'_>, ast::Component)>,
    ) {
        let callee = callee.map(|(_, component)| component);
        if let Some(parent) = layout.parent
            && !matches!(
                layout.enclosing_controller,
                Some(Controller::Overlay | Controller::CommandPalette)
            )
        {
            let backdrop = parent.node.name().map(name).as_deref() == Some("stack")
                && dismiss_backdrop(self.source, node);
            if (backdrop
                || overlay(tag)
                || callee.and_then(native_controller) == Some(Controller::CommandPalette))
                && pane(node, backdrop, callee)
            {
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
