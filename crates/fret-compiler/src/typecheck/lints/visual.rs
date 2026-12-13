//! Describe unreachable visual rules and disabled ink that is shadowed by a leaf.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::catalog::ControlId;
use crate::typecheck::expr::PSEUDO_STATES;
use crate::typecheck::nodes::element_properties;

use super::control_projection;
use super::sizing::{SkinValue, SourcedValue, resting_property};
use super::{
    AstNode, BuiltinDirective, Controller, Expr, K, Lints, Source, SyntaxNode, actual,
    component_root, decorative, directives, dot, evaluate_when, has_directive, is_false, key, name,
    skins, ungroup,
};
use fret_syntax::ast;

fn mask(states: &[&str]) -> u16 {
    PSEUDO_STATES
        .iter()
        .enumerate()
        .filter(|(_, state)| states.contains(state))
        .fold(0, |mask, (index, _)| mask | (1 << index))
}

fn controller_states() -> u16 {
    mask(&[
        "selected",
        "checked",
        "indeterminate",
        "open",
        "active",
        "dragging",
        "drop_target",
        "invalid",
    ])
}

#[derive(Clone, Copy)]
pub(super) enum VisualControl {
    Native(Controller),
    Catalog(ControlId),
    Host,
}

impl VisualControl {
    fn projections(self, lints: &Lints<'_, '_>, part: Option<&str>) -> u16 {
        match self {
            Self::Native(controller) => mask(control_projection::states(controller, part)),
            Self::Catalog(id) => {
                // The v1 catalog names output channels and their sources. Custom
                // controls can also project additional state through the host.
                lints
                    .catalogs
                    .get(id)
                    .filter(|control| control.package == "fret-base")
                    .and_then(|control| Controller::for_tag(&control.key))
                    .map_or_else(controller_states, |native| {
                        mask(control_projection::states(native, part))
                    })
            }
            Self::Host => controller_states(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct VisualContext<'a> {
    component_root: bool,
    wrapped_root: Option<VisualControl>,
    ancestor_control: Option<VisualControl>,
    disabled_ink: Option<&'a ast::Node>,
}

impl VisualContext<'_> {
    pub(super) fn with_root(mut self, control: Option<VisualControl>) -> Self {
        self.component_root = true;
        self.wrapped_root = control;
        self
    }
}

#[derive(Default)]
struct VisualRules<'a> {
    whens: Vec<(Source<'a>, ast::WhenBlock)>,
    parts: Vec<ast::PartSkin>,
}

impl<'a> VisualRules<'a> {
    fn for_node(source: Source<'a>, node: &ast::Node) -> Self {
        let mut rules = Self::default();
        if let Some(skin) = actual(node, "skin") {
            skins::visit(source, skin, |origin, item| {
                if let Some(item) = item {
                    if let Some(when) = ast::WhenBlock::cast(item.clone()) {
                        rules.whens.push((origin, when));
                    } else if let Some(part) = ast::PartSkin::cast(item) {
                        rules.parts.push(part);
                    }
                }
            });
        }
        rules.whens.extend(
            node.items()
                .filter_map(|item| Some((source, ast::WhenBlock::cast(item.syntax().clone())?))),
        );
        rules
    }

    fn disabled_style(&self, color_only: bool) -> bool {
        self.whens
            .iter()
            .any(|(_, when)| disabled_style(when, false, color_only))
    }

    fn matches_disabled_color(&self, child: &SourcedValue<'_>) -> bool {
        let mut found = false;
        for (origin, when) in &self.whens {
            if !disabled_style(when, false, true) {
                continue;
            }
            for property in when.syntax().descendants().filter_map(ast::Property::cast) {
                if key(property.key()).as_deref() == Some("color")
                    && let Some(color) = property.value()
                {
                    if !same_color(child, &(*origin, color)) {
                        return false;
                    }
                    found = true;
                }
            }
        }
        found
    }
}

fn same_color(
    (left_source, left): &SourcedValue<'_>,
    (right_source, right): &SourcedValue<'_>,
) -> bool {
    if let Some((left, right)) = super::literal(left).zip(super::literal(right)) {
        return left.text() == right.text();
    }
    let token = |expression: &Expr| match ungroup(expression.clone()) {
        Some(Expr::Token(query)) => query.path(),
        _ => None,
    };
    let Some((left_token, right_token)) = token(left).zip(token(right)) else {
        return false;
    };
    let resolve = |source: Source<'_>, token: &ast::TokenPath| {
        let head = token
            .head()
            .map(|token| token.text().to_owned())
            .collect::<Vec<_>>()
            .join("::");
        let (origin, definition) = source.resolve(&head)?;
        Some(origin.at(definition))
    };
    left_token.syntax().text() == right_token.syntax().text()
        && resolve(*left_source, &left_token)
            .is_some_and(|left| Some(left) == resolve(*right_source, &right_token))
}

fn disabled_style(when: &ast::WhenBlock, disabled: bool, color_only: bool) -> bool {
    let Some(condition) = when.condition() else {
        return false;
    };
    let state = mask(&["disabled"]);
    if evaluate_when(condition.clone(), &|bit| (bit == state).then_some(true)) == Some(false) {
        return false;
    }
    let disabled =
        disabled || evaluate_when(condition, &|bit| (bit == state).then_some(false)) == Some(false);
    when.items().any(|item| {
        if let Some(nested) = ast::WhenBlock::cast(item.syntax().clone()) {
            disabled_style(&nested, disabled, color_only)
        } else {
            disabled
                && ast::Property::cast(item.syntax().clone()).is_some_and(|property| {
                    !color_only || key(property.key()).as_deref() == Some("color")
                })
        }
    })
}

fn redirected(node: &ast::Node) -> u16 {
    directives(node)
        .filter(|directive| directive.builtin() == Some(BuiltinDirective::VisualFrom))
        .filter_map(|directive| directive.payload())
        .flat_map(|payload| {
            payload
                .arguments()
                .filter_map(|arg| arg.value())
                .collect::<Vec<_>>()
        })
        .filter_map(|value| dot(&value))
        .fold(0, |states, state| states | mask(&[&state]))
}

fn styled_property<'a>(
    source: Source<'a>,
    node: &ast::Node,
    keys: &[&str],
) -> Option<SourcedValue<'a>> {
    match resting_property(source, node, keys) {
        Some(SkinValue::Value(value))
            if !super::literal(&value.1).is_some_and(|token| token.text() == "null") =>
        {
            Some(value)
        }
        _ => None,
    }
}

fn disabled_color_branch(source: Source<'_>, owner: &ast::Node, color: Expr) -> bool {
    let Some((_, disabled)) = styled_property(source, owner, &["disabled"]) else {
        return false;
    };
    let Some(Expr::Ternary(color)) = ungroup(color) else {
        return false;
    };
    fn test(expression: Expr) -> Option<String> {
        let expression = match ungroup(expression)? {
            Expr::Prefix(prefix) if prefix.operator()?.kind() == K::Bang => {
                ungroup(prefix.operand()?)?
            }
            expression => expression,
        };
        Some(expression.syntax().text().trim().to_owned())
    }
    color
        .operands()
        .next()
        .and_then(test)
        .zip(test(disabled))
        .is_some_and(|(a, b)| a == b)
}

fn authored_projection(source: Source<'_>, node: &ast::Node) -> u16 {
    let mut states = 0;
    for (property, state) in [
        ("selected", "selected"),
        ("checked", "checked"),
        ("aria_invalid", "invalid"),
        ("a11y_invalid", "invalid"),
    ] {
        if styled_property(source, node, &[property]).is_some() {
            states |= mask(&[state]);
        }
    }
    if node
        .actuals()
        .is_some_and(|actuals| actuals.spreads().next().is_some())
    {
        states |= mask(&["selected", "checked", "invalid"]);
    }
    if has_directive(node, BuiltinDirective::Portal) {
        states |= mask(&["open"]);
    }
    states
}

fn part_keys(node: &ast::Node) -> impl Iterator<Item = String> {
    node.parts()
        .filter(|part| part.inner_part().is_none())
        .filter_map(|part| key(part.name()))
}

fn leaf(tag: &str) -> bool {
    matches!(tag, "text" | "icon" | "image" | "rich_text")
}

impl Lints<'_, '_> {
    pub(super) fn declared_visual_control(
        &self,
        source: Source<'_>,
        component: &ast::Component,
    ) -> Option<VisualControl> {
        let tag = name(component.wraps()?.controller()?);
        Some(
            self.visual_control(source, &tag)
                .unwrap_or(VisualControl::Host),
        )
    }

    fn visual_control(&self, source: Source<'_>, tag: &str) -> Option<VisualControl> {
        Controller::for_tag(tag)
            .map(VisualControl::Native)
            .or_else(|| {
                self.catalogs
                    .resolve(source.package()?, tag)
                    .map(VisualControl::Catalog)
            })
    }

    pub(super) fn visual_rules<'a>(
        &mut self,
        node: &'a ast::Node,
        tag: &str,
        callee: Option<(Source<'_>, &ast::Component)>,
        interactive: bool,
        context: VisualContext<'a>,
    ) -> VisualContext<'a> {
        let control = context.wrapped_root.or_else(|| match callee {
            Some((origin, component)) => self.declared_visual_control(origin, component),
            None => self.visual_control(self.source, tag),
        });
        let rules = VisualRules::for_node(self.source, node);
        let mut disabled_ink = context.disabled_ink;
        if !rules.whens.is_empty() || !rules.parts.is_empty() {
            let mut unavailable = 0;
            if control.is_some() || callee.is_none() && element_properties(tag).is_some() {
                // A forwarding root can acquire another controller's projection
                // when the caller supplies it to a controller part slot.
                let forwarding_root = context.component_root
                    && context.wrapped_root.is_none()
                    && node
                        .actuals()
                        .is_some_and(|actuals| actuals.spreads().next().is_some());
                if !forwarding_root && control.or(context.ancestor_control).is_some() {
                    let root = control.map_or(0, |control| control.projections(self, None));
                    let attached = context.ancestor_control.or(control).map_or(0, |control| {
                        part_keys(node).fold(0, |states, part| {
                            states | control.projections(self, Some(&part))
                        })
                    });
                    unavailable |= controller_states() & !(root | attached);
                }
                let no_hit = resting_property(self.source, node, &["hit"]).is_some_and(|value| {
                    matches!(value, SkinValue::Value((_, value)) if matches!(dot(&value).as_deref(), Some("none" | "passthrough")))
                });
                if !context.component_root
                    && control.is_none()
                    && !interactive
                    && part_keys(node).next().is_none()
                    && (no_hit || leaf(tag) && decorative(node))
                {
                    unavailable |= mask(&["hover", "pressed", "focus_visible"]);
                }
            }
            if !has_directive(node, BuiltinDirective::AttachTo) {
                unavailable &= !(redirected(node) | authored_projection(self.source, node));
                if let Some((origin, component)) = callee
                    && let Some(root) = component_root(component)
                {
                    unavailable &= !(redirected(&root) | authored_projection(origin, &root));
                }
                // Part styles inside a skin evaluate the skin host's state.
                // A skin attached directly to a controller part uses that part's state.
                for when in rules.whens.iter().map(|(_, when)| when.clone()).chain(
                    rules
                        .parts
                        .iter()
                        .filter_map(ast::PartSkin::body)
                        .flat_map(|body| {
                            body.items()
                                .filter_map(|item| ast::WhenBlock::cast(item.syntax().clone()))
                                .collect::<Vec<_>>()
                        }),
                ) {
                    self.unprojected(node.syntax(), when, unavailable);
                }
            }
            let disabled_capable = control.is_some()
                || interactive
                || part_keys(node).next().is_some() && context.ancestor_control.is_some()
                || styled_property(self.source, node, &["disabled"]).is_some()
                    && !is_false(actual(node, "disabled"))
                || redirected(node) & mask(&["disabled"]) != 0;
            if disabled_capable && rules.disabled_style(true) {
                disabled_ink = Some(node);
            }
        }
        if let Some(owner) = context.disabled_ink
            && let Some(color) = styled_property(self.source, node, &["color"])
            && !rules.disabled_style(false)
        {
            let is_leaf = matches!(tag, "text" | "icon")
                || callee.is_some_and(|(_, component)| {
                    component_root(component)
                        .and_then(|root| root.name())
                        .map(name)
                        .is_some_and(|tag| matches!(tag.as_str(), "text" | "icon"))
                });
            if is_leaf
                && !disabled_color_branch(self.source, owner, color.1.clone())
                && !VisualRules::for_node(self.source, owner).matches_disabled_color(&color)
            {
                self.emit(
                    "dead_disabled_child_color",
                    node.syntax(),
                    "inherit the disabled color from the control or give this leaf its own disabled style",
                );
            }
            // A resting color on an intermediate node stops the inherited ink.
            disabled_ink = None;
        }
        VisualContext {
            component_root: false,
            wrapped_root: None,
            ancestor_control: control.or(context.ancestor_control),
            disabled_ink,
        }
    }

    fn unprojected(&mut self, site: &SyntaxNode, when: ast::WhenBlock, unavailable: u16) {
        if unavailable == 0 {
            return;
        }
        let Some(condition) = when.condition() else {
            return;
        };
        if evaluate_when(condition.clone(), &|_| None) == Some(false) {
            return;
        }
        if evaluate_when(condition.clone(), &|bit| {
            (unavailable & bit != 0).then_some(false)
        }) == Some(false)
        {
            self.emit(
                "unprojected_control_pseudo",
                site,
                format!("`when {}` needs a pseudo-state unavailable here. Style the projecting part or use @visual_from", condition.syntax().text().trim()),
            );
        } else {
            for nested in when
                .items()
                .filter(|item| item.syntax().kind() == K::WhenBlock)
            {
                if let Some(when) = ast::WhenBlock::cast(nested.syntax().clone()) {
                    self.unprojected(site, when, unavailable);
                }
            }
        }
    }
}
