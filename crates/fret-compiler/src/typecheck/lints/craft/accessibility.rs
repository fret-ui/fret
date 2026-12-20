//! Source checks for event ownership and live region content.

use super::super::{branches, decorative};
use super::{
    AstNode, Controller, Expr, K, Lints, SyntaxNode, ast, dot, inline_property, key, name, skins,
    ungroup,
};

fn has_case(value: Expr, cases: &[&str]) -> bool {
    match ungroup(value) {
        Some(Expr::Ternary(expr)) => skins::Bindings::default()
            .ternary_branches(&expr)
            .any(|value| has_case(value, cases)),
        Some(Expr::Match(expr)) => skins::Bindings::default()
            .match_branches(&expr)
            .any(|value| has_case(value, cases)),
        Some(value) => dot(&value).is_some_and(|case| cases.contains(&case.as_str())),
        None => false,
    }
}

// Count simultaneous content, not both sides of an if/else or match.
fn body_count(syntax: &SyntaxNode) -> usize {
    match syntax.kind() {
        K::IfNode | K::MatchNode => branches(syntax)
            .flatten()
            .map(|branch| body_count(&branch))
            .max()
            .unwrap_or(0),
        K::Node => {
            let Some(node) = ast::Node::cast(syntax.clone()) else {
                return 0;
            };
            if decorative(&node) {
                return 0;
            }
            if matches!(node.name().map(name).as_deref(), Some("text" | "rich_text")) {
                return 1;
            }
            node.body().map_or(0, |body| body_count(body.syntax()))
        }
        K::Slot => {
            let Some(slot) = ast::Slot::cast(syntax.clone()) else {
                return 0;
            };
            let body = matches!(
                key(slot.key()).as_deref(),
                None | Some("body" | "description" | "message" | "content" | "title")
            );
            usize::from(body).max(slot.body().map_or(0, |body| body_count(body.syntax())))
        }
        K::Body | K::NodeBody | K::FillSlot | K::ForNode => {
            syntax.children().map(|child| body_count(&child)).sum()
        }
        _ => 0,
    }
}

impl Lints<'_, '_> {
    pub(super) fn implicit_icon_color(&mut self, node: &ast::Node) {
        const RULE: &str = "implicit_icon_color";
        if !self.enabled(RULE) {
            return;
        }
        let Some((_, callee)) = super::super::component_call(self.source, node) else {
            return;
        };
        if callee.name().map(name).as_deref() != Some("Icon") {
            return;
        }
        let Some(color_index) = callee.parameters().and_then(|params| {
            params.parameters().enumerate().find_map(|(index, param)| {
                (param.name().map(name).as_deref() == Some("color")
                    && param
                        .default_value()
                        .is_some_and(|default| !skins::null(&default)))
                .then_some(index)
            })
        }) else {
            return;
        };
        let has_color = node.actuals().is_some_and(|actuals| {
            let mut positional = 0usize;
            actuals.arguments().any(|arg| {
                if let Some(arg_key) = arg.key() {
                    key(Some(arg_key)).as_deref() == Some("color")
                } else {
                    let matches = positional == color_index;
                    positional += 1;
                    matches
                }
            })
        });
        if !has_color {
            self.emit(
                RULE,
                node.syntax(),
                "Icon omits `color:` and falls back to its fixed default; pass an explicit token `color:` or `color: null` to inherit",
            );
        }
    }

    pub(super) fn live_region(&mut self, node: &ast::Node) {
        const RULE: &str = "live_region_label_masks_body";
        if self.enabled(RULE)
            && let Some(label) = inline_property(node, &["a11y_label", "aria_label"])
            && !skins::null(&label)
            && !decorative(node)
            && (inline_property(node, &["role", "a11y_role"])
                .is_some_and(|role| has_case(role, &["alert", "status"]))
                || inline_property(node, &["aria_live", "a11y_live"])
                    .is_some_and(|live| has_case(live, &["polite", "assertive"])))
            && node
                .body()
                .is_some_and(|body| body_count(body.syntax()) > 1)
        {
            self.emit(RULE, label.syntax(), "An explicit label can mask the live region body. Use labelled_by for the title and described_by for the description");
        }
    }

    pub(in super::super) fn primitive_press(
        &mut self,
        node: &ast::Node,
        tag: &str,
        wrapped: Option<Controller>,
    ) {
        const RULE: &str = "dead_press_on_primitive";
        if !self.enabled(RULE)
            || matches!(wrapped, Some(Controller::Button | Controller::HoldButton))
            || !matches!(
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
            )
        {
            return;
        }
        for on in node
            .items()
            .filter_map(|item| ast::On::cast(item.syntax().clone()))
        {
            if let Some(event) = on.event()
                && event.identifier().is_some_and(|key| key.text() == "press")
            {
                self.emit(RULE, event.syntax(), format!("`{tag}` does not emit press. Use `on click` or wrap headless::Button or headless::HoldButton"));
            }
        }
    }
}
