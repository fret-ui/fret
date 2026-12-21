//! Describe unreachable visual rules and disabled ink that is shadowed by a leaf.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use crate::catalog::ControlId;
use crate::typecheck::expr::PSEUDO_STATES;
use crate::typecheck::nodes::element_properties;

use super::control_projection;
use super::sizing::{SkinValue, SourcedValue, resting_property};
use super::{
    AstNode, BuiltinDirective, Controller, Expr, K, Lints, Source, SyntaxNode, actual,
    component_call, component_root, directives, dot, has_directive, is_false, key, literal, name,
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
    // Mirror the targets that can own a Space press in the native controllers.
    fn keyboard_press(self, part: Option<&str>) -> bool {
        use Controller::*;
        match self {
            Self::Native(controller) => matches!(
                (controller, part),
                (Button | Toggle | Checkbox | Switch, None | Some("trigger"))
                    | (CheckboxGroup, Some("trigger"))
                    | (CheckboxGroup | ToggleGroup | RadioGroup, Some("item"))
                    | (Typewriter, None | Some("advance"))
            ),
            // Host controls may implement their own activation routes.
            Self::Catalog(_) | Self::Host => true,
        }
    }

    fn projections(self, lints: &Lints<'_, '_>, part: Option<&str>) -> u16 {
        match self {
            Self::Native(controller) => mask(control_projection::states(controller, part)),
            Self::Catalog(id) => {
                // Additional custom projections can be supplied by the host.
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

#[derive(Default)]
pub(super) struct Handles {
    nodes: BTreeMap<String, Vec<ast::Node>>,
    pooled: bool,
}

impl Handles {
    pub(super) fn new(component: &ast::Component, pooled: bool) -> Self {
        let mut nodes = BTreeMap::<String, Vec<ast::Node>>::new();
        for node in component.syntax().descendants().filter_map(ast::Node::cast) {
            if let Some(handle) = node.reference().and_then(|reference| reference.name()) {
                nodes
                    .entry(handle.text().to_owned())
                    .or_default()
                    .push(node);
            }
        }
        Self { nodes, pooled }
    }

    fn target(&self, reference: &ast::Ref) -> Option<&ast::Node> {
        let handle = reference.name()?;
        let reference = reference.syntax().range();
        let mut best = None;
        let mut best_size = u32::MAX;
        for node in self.nodes.get(handle.text())? {
            let scope = std::iter::successors(node.syntax().parent(), |node| node.parent())
                .find(|node| matches!(node.kind(), K::ForNode | K::FillSlot));
            let size = if let Some(scope) = scope {
                let range = scope.range();
                if reference.start < range.start || reference.end > range.end {
                    continue;
                }
                range.end - range.start
            } else {
                u32::MAX
            };
            if size < best_size {
                best_size = size;
                best = Some(Some(node));
            } else if size == best_size {
                best = Some(if best.is_none() { Some(node) } else { None });
            }
        }
        best.flatten()
    }
}

#[derive(Clone, Copy)]
struct DisabledInk<'a> {
    owner: &'a ast::Node,
    unavailable: u16,
}

#[derive(Clone, Copy, Default)]
pub(super) struct VisualContext<'a> {
    handles: Option<&'a Handles>,
    component_root: bool,
    wrapped_root: Option<VisualControl>,
    pooled_root: bool,
    ancestor_control: Option<VisualControl>,
    hit_blocked: bool,
    disabled_ink: Option<DisabledInk<'a>>,
}

impl<'a> VisualContext<'a> {
    pub(super) fn root(handles: &'a Handles, control: Option<VisualControl>) -> Self {
        Self {
            handles: Some(handles),
            component_root: true,
            wrapped_root: control,
            pooled_root: handles.pooled,
            ..Self::default()
        }
    }

    fn descendants(self, control: Option<VisualControl>, hit_none: bool) -> Self {
        Self {
            ancestor_control: control.or(self.ancestor_control),
            hit_blocked: self.hit_blocked || hit_none,
            component_root: false,
            wrapped_root: None,
            pooled_root: false,
            ..self
        }
    }
}

// Keep the opt-in ancestor check separate from existing projection diagnostics.
#[derive(Clone, Copy, Default)]
struct Missing {
    local: u16,
    blocked: u16,
}

impl Missing {
    fn new(
        local: u16,
        context: VisualContext<'_>,
        node: &ast::Node,
        control: Option<VisualControl>,
    ) -> Self {
        // Space presses are owned by the focused control, independently of pointer hits.
        let keyboard_press = control.is_some_and(|control| control.keyboard_press(None))
            || context.ancestor_control.is_some_and(|control| {
                part_keys(node).any(|part| control.keyboard_press(Some(&part)))
            })
            || local & mask(&["focus_visible"]) == 0 && super::interactive_role(node);
        let pointer_only = if keyboard_press {
            mask(&["hover"])
        } else {
            mask(&["hover", "pressed"])
        };
        Self {
            local: if keyboard_press {
                local & !mask(&["pressed"])
            } else {
                local
            },
            blocked: if context.hit_blocked { pointer_only } else { 0 },
        }
    }
}

struct VisualRule<'a> {
    source: Source<'a>,
    when: ast::WhenBlock,
    bindings: skins::Bindings,
}

#[derive(Default)]
struct VisualRules<'a> {
    whens: Vec<VisualRule<'a>>,
    // Rules in a part style evaluate against the host, but cannot color the host.
    part_whens: Vec<VisualRule<'a>>,
}

impl<'a> VisualRules<'a> {
    fn for_node(source: Source<'a>, node: &ast::Node) -> Self {
        let mut rules = Self::default();
        if let Some(skin) = actual(node, "skin") {
            let variants = skins::variants(source, skin);
            for item in variants.into_iter().flatten() {
                let Some(syntax) = item.syntax else { continue };
                if let Some(when) = ast::WhenBlock::cast(syntax.clone()) {
                    rules.whens.push(VisualRule {
                        source: item.source,
                        when,
                        bindings: (*item.bindings).clone(),
                    });
                } else if let Some(body) = ast::PartSkin::cast(syntax).and_then(|part| part.body())
                {
                    rules.part_whens.extend(body.items().filter_map(|entry| {
                        Some(VisualRule {
                            source: item.source,
                            when: ast::WhenBlock::cast(entry.syntax().clone())?,
                            bindings: (*item.bindings).clone(),
                        })
                    }));
                }
            }
        }
        rules.whens.extend(node.items().filter_map(|item| {
            Some(VisualRule {
                source,
                when: ast::WhenBlock::cast(item.syntax().clone())?,
                bindings: skins::Bindings::default(),
            })
        }));
        rules
    }

    fn disabled_colors(
        &self,
        resting: Option<&SourcedValue<'a>>,
        unavailable: u16,
    ) -> Vec<SourcedValue<'a>> {
        let mut colors = Vec::new();
        for rule in &self.whens {
            rule.disabled_colors(&rule.when, true, unavailable, &mut colors);
        }
        colors.retain(|color| resting.is_none_or(|resting| !same_color(resting, color)));
        colors
    }
}

impl<'a> VisualRule<'a> {
    fn disabled_colors(
        &self,
        when: &ast::WhenBlock,
        reachable_enabled: bool,
        unavailable: u16,
        colors: &mut Vec<SourcedValue<'a>>,
    ) {
        let Some(condition) = when.condition() else {
            return;
        };
        let disabled = mask(&["disabled"]);
        let evaluate = |on| {
            self.bindings.guard(condition.clone(), &|bit| {
                if bit == disabled {
                    Some(on)
                } else {
                    (unavailable & bit != 0).then_some(false)
                }
            })
        };
        if evaluate(true) == Some(false) {
            return;
        }
        let reachable_enabled = reachable_enabled && evaluate(false) != Some(false);
        for item in when.items() {
            if let Some(nested) = ast::WhenBlock::cast(item.syntax().clone()) {
                self.disabled_colors(&nested, reachable_enabled, unavailable, colors);
            } else if !reachable_enabled
                && let Some(property) = ast::Property::cast(item.syntax().clone())
                && key(property.key()).as_deref() == Some("color")
                && let Some(color) = property.value()
            {
                colors.push((self.source, color));
            }
        }
    }
}

fn same_color(
    (left_source, left): &SourcedValue<'_>,
    (right_source, right): &SourcedValue<'_>,
) -> bool {
    if let Some((left, right)) = literal(left).zip(literal(right)) {
        return left.text() == right.text();
    }
    if left.syntax().text() != right.syntax().text() {
        return false;
    }
    if left_source.module == right_source.module {
        return true;
    }
    let resolve = |source: Source<'_>, expression: &Expr| {
        let Expr::Token(query) = ungroup(expression.clone())? else {
            return None;
        };
        let head = query
            .path()?
            .head()
            .map(|token| token.text().to_owned())
            .collect::<Vec<_>>()
            .join("::");
        let (origin, definition) = source.resolve(&head)?;
        Some(origin.at(definition))
    };
    resolve(*left_source, left).is_some_and(|left| Some(left) == resolve(*right_source, right))
}

fn styled_property<'a>(
    source: Source<'a>,
    node: &ast::Node,
    keys: &[&str],
) -> Option<SourcedValue<'a>> {
    match resting_property(source, node, keys) {
        Some(SkinValue::Value(value)) if !skins::null(&value.1) => Some(value),
        _ => None,
    }
}

fn disabled_color_branch(
    source: Source<'_>,
    owner: &ast::Node,
    (origin, color): &SourcedValue<'_>,
) -> bool {
    let Some((disabled_source, disabled)) = styled_property(source, owner, &["disabled"]) else {
        return false;
    };
    let Some(Expr::Ternary(color)) = ungroup(color.clone()) else {
        return false;
    };
    fn test(expression: Expr) -> Option<Expr> {
        match ungroup(expression)? {
            Expr::Prefix(prefix) if prefix.operator()?.kind() == K::Bang => {
                ungroup(prefix.operand()?)
            }
            expression => Some(expression),
        }
    }
    let mut branches = color.operands();
    let Some((condition, disabled)) = branches.next().and_then(test).zip(test(disabled)) else {
        return false;
    };
    condition.syntax().text() == disabled.syntax().text()
        && origin.module == disabled_source.module
        && branches
            .next()
            .zip(branches.next())
            .is_some_and(|(yes, no)| !same_color(&(*origin, yes), &(*origin, no)))
}

fn authored_projection(source: Source<'_>, node: &ast::Node) -> u16 {
    let mut states = 0;
    for (property, state) in [
        ("selected", "selected"),
        ("checked", "checked"),
        ("aria_expanded", "open"),
        ("aria_invalid", "invalid"),
        ("a11y_invalid", "invalid"),
        ("drop_kinds", "drop_target"),
    ] {
        if styled_property(source, node, &[property]).is_some()
            || node
                .items()
                .filter_map(|item| ast::WhenBlock::cast(item.syntax().clone()))
                .any(|when| {
                    when.syntax()
                        .descendants()
                        .filter_map(ast::Property::cast)
                        .any(|entry| key(entry.key()).as_deref() == Some(property))
                })
        {
            states |= mask(&[state]);
        }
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

fn forwarding(node: &ast::Node) -> bool {
    node.actuals()
        .is_some_and(|actuals| actuals.spreads().next().is_some())
}

fn selectable(source: Source<'_>, node: &ast::Node, tag: &str) -> bool {
    tag == "text"
        && styled_property(source, node, &["selectable"])
            .is_some_and(|(_, value)| !is_false(Some(value)))
}

fn interaction_states(source: Source<'_>, node: &ast::Node, tag: &str, control: bool) -> u16 {
    // Passive text and images default to IgnoreSelf. Selectable text and
    // authored background paint can give those primitives a hit surface.
    let default_hit = !matches!(
        tag,
        "text" | "rich_text" | "icon" | "image" | "spacer" | "divider"
    ) || selectable(source, node, tag)
        || ["bg", "bg_image", "material"]
            .into_iter()
            .any(|key| resting_property(source, node, &[key]).is_some());
    let hit = match resting_property(source, node, &["hit"]) {
        Some(SkinValue::Value((_, value))) => {
            !matches!(dot(&value).as_deref(), Some("none" | "passthrough"))
        }
        Some(SkinValue::Unknown) => true,
        None => default_hit,
    };
    let focus = control
        || selectable(source, node, tag)
        || has_directive(node, BuiltinDirective::Focus)
        || match resting_property(source, node, &["focus_mode", "focusable"]) {
            Some(SkinValue::Value((_, value))) => {
                dot(&value).as_deref() != Some("none") && !is_false(Some(value))
            }
            Some(SkinValue::Unknown) => true,
            None => false,
        };
    let mut states = 0;
    if hit {
        states |= mask(&["hover", "pressed"]);
    }
    if focus {
        states |= mask(&["focus_visible"]);
    }
    states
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

    fn node_control(
        &self,
        tag: &str,
        callee: Option<(Source<'_>, &ast::Component)>,
        context: VisualContext<'_>,
    ) -> Option<VisualControl> {
        context.wrapped_root.or_else(|| match callee {
            Some((origin, component)) => self.declared_visual_control(origin, component),
            None => self.visual_control(self.source, tag),
        })
    }

    fn unavailable(
        &self,
        node: &ast::Node,
        tag: &str,
        call: bool,
        control: Option<VisualControl>,
        context: VisualContext<'_>,
    ) -> u16 {
        if has_directive(node, BuiltinDirective::AttachTo)
            || context.component_root && context.wrapped_root.is_none() && forwarding(node)
            || control.is_none()
                && (call
                    || element_properties(tag).is_none()
                    || matches!(tag, "host_slot" | "render_slot" | "viewport" | "canvas"))
        {
            return 0;
        }
        let attached = context.ancestor_control.or(control);
        let bound_part = attached.is_some() && part_keys(node).next().is_some();
        if attached.is_none() && part_keys(node).next().is_some() {
            // A part on a template without a controller may be bound by a
            // caller's slot, an exported part alias, or a host kit.
            return 0;
        }
        let mut available = control.map_or(0, |control| control.projections(self, None));
        if let Some(control) = attached {
            available |= part_keys(node).fold(0, |states, part| {
                states | control.projections(self, Some(&part))
            });
        }
        if context.pooled_root {
            available |= mask(control_projection::states(
                Controller::TreeView,
                Some("item"),
            ));
        }
        if matches!(control, Some(VisualControl::Native(Controller::Button)))
            && actual(node, "item_key").is_some()
            && (part_keys(node).any(|part| matches!(part.as_str(), "item" | "option"))
                || context.pooled_root
                || actual(node, "draggable").is_some())
        {
            // A standalone button can also be mounted as an option of an enclosing collection.
            available |= mask(&["active", "drop_target"]);
        }
        if forwarding(node) {
            available |= mask(&[
                "selected",
                "checked",
                "invalid",
                "open",
                "hover",
                "pressed",
                "focus_visible",
            ]);
        }
        available |= authored_projection(self.source, node);
        available |= interaction_states(
            self.source,
            node,
            tag,
            control.is_some() || bound_part || context.pooled_root,
        );
        (controller_states() | mask(&["hover", "pressed", "focus_visible"])) & !available
    }

    fn blocks_hits(&self, node: &ast::Node) -> bool {
        self.enabled("dead_hit_none_pseudo")
            && styled_property(self.source, node, &["hit"])
                .is_some_and(|(_, hit)| dot(&hit).as_deref() == Some("none"))
    }

    fn handle_unavailable(&self, target: &ast::Node, context: VisualContext<'_>) -> Missing {
        let mut chain = Vec::new();
        let mut component = None;
        for ancestor in std::iter::successors(target.syntax().parent(), |node| node.parent()) {
            if let Some(node) = ast::Node::cast(ancestor.clone()) {
                chain.push(node);
            } else if let Some(declaration) = ast::Component::cast(ancestor.clone()) {
                component = Some(declaration);
                break;
            }
        }
        let Some(component) = component else {
            return Missing::default();
        };
        let mut context = VisualContext {
            component_root: true,
            wrapped_root: self.declared_visual_control(self.source, &component),
            pooled_root: context.handles.is_some_and(|handles| handles.pooled),
            ..VisualContext::default()
        };
        for node in chain.iter().rev() {
            let callee = component_call(self.source, node);
            let tag = node.name().map(name).unwrap_or_default();
            let control = self.node_control(
                &tag,
                callee.as_ref().map(|(origin, callee)| (*origin, callee)),
                context,
            );
            context = context.descendants(control, self.blocks_hits(node));
        }
        let tag = target.name().map(name).unwrap_or_default();
        let callee = component_call(self.source, target);
        let control = self.node_control(
            &tag,
            callee.as_ref().map(|(origin, callee)| (*origin, callee)),
            context,
        );
        let local = self.unavailable(target, &tag, callee.is_some(), control, context);
        let mut missing = Missing::new(local, context, target, control);
        // @visual_from also sees focus within the referenced subtree.
        if target.body().is_some_and(|body| {
            body.syntax()
                .descendants()
                .any(|item| item.kind() == K::Node || item.kind() == K::Slot)
        }) {
            missing.local &= !mask(&["focus_visible"]);
        }
        missing
    }

    fn redirected(
        &self,
        node: &ast::Node,
        context: VisualContext<'_>,
        mut unavailable: Missing,
    ) -> (Missing, u16) {
        let mut routed = 0;
        for payload in directives(node)
            .filter(|d| d.builtin() == Some(BuiltinDirective::VisualFrom))
            .filter_map(|d| d.payload())
        {
            let mut args = payload.arguments().filter_map(|arg| arg.value());
            let Some(Expr::Handle(reference)) = args.next().and_then(ungroup) else {
                continue;
            };
            let states = args
                .filter_map(|value| dot(&value))
                .fold(0, |states, state| states | mask(&[&state]));
            let target = context
                .handles
                .and_then(|handles| handles.target(&reference));
            let missing = target.map_or_else(Missing::default, |target| {
                self.handle_unavailable(target, context)
            });
            unavailable.local = (unavailable.local & !states) | (missing.local & states);
            unavailable.blocked = (unavailable.blocked & !states) | (missing.blocked & states);
            routed |= states;
        }
        (unavailable, routed)
    }

    pub(super) fn visual_rules<'a>(
        &mut self,
        node: &'a ast::Node,
        tag: &str,
        callee: Option<(Source<'_>, &ast::Component)>,
        interactive: bool,
        context: VisualContext<'a>,
    ) -> VisualContext<'a> {
        let control = self.node_control(tag, callee, context);
        let rules = VisualRules::for_node(self.source, node);
        let local = self.unavailable(node, tag, callee.is_some(), control, context);
        let (missing, routed) =
            self.redirected(node, context, Missing::new(local, context, node, control));
        let unavailable = missing.local;
        if interactive && routed & mask(&["hover", "focus_visible", "pressed"]) != 0 {
            self.emit(
                "visual_from_shadows_interactive_pseudo",
                node.syntax(),
                "project the state onto a non-interactive container so this control retains its own hover, press and focus feedback",
            );
        }
        if !has_directive(node, BuiltinDirective::AttachTo) {
            let mut reported = BTreeSet::new();
            for rule in rules.whens.iter().chain(&rules.part_whens) {
                self.unprojected(node.syntax(), rule, &rule.when, missing, &mut reported);
            }
        }

        let mut next = context.descendants(control, self.blocks_hits(node));
        let color = styled_property(self.source, node, &["color"]);
        let disabled_colors = rules.disabled_colors(color.as_ref(), unavailable);
        if let Some(owner) = context.disabled_ink
            && let Some(color) = &color
        {
            let is_leaf = matches!(tag, "text" | "icon")
                || callee.is_some_and(|(source, component)| {
                    component_root(component)
                        .and_then(|root| super::text_layout::native_leaf(source, &root))
                        .and_then(|(_, root)| root.name().map(name))
                        .is_some_and(|tag| matches!(tag.as_str(), "text" | "icon"))
                });
            if is_leaf
                && disabled_colors.is_empty()
                && !disabled_color_branch(self.source, owner.owner, color)
            {
                let owner_base = styled_property(self.source, owner.owner, &["color"]);
                let ancestor_colors = VisualRules::for_node(self.source, owner.owner)
                    .disabled_colors(owner_base.as_ref(), owner.unavailable);
                if ancestor_colors
                    .iter()
                    .any(|disabled| !skins::null(&disabled.1) && !same_color(color, disabled))
                {
                    self.emit("dead_disabled_child_color", node.syntax(), "inherit the disabled color from the control or give this leaf its own disabled color");
                }
            }
            // A resting color on an intermediate node stops the inherited ink.
            next.disabled_ink = None;
        }
        let disabled_capable = control.is_some()
            || interactive
            || part_keys(node).next().is_some() && context.ancestor_control.is_some()
            || styled_property(self.source, node, &["disabled"]).is_some()
                && !is_false(actual(node, "disabled"))
            || routed & mask(&["disabled"]) != 0;
        if disabled_capable && disabled_colors.iter().any(|(_, color)| !skins::null(color)) {
            next.disabled_ink = Some(DisabledInk {
                owner: node,
                unavailable,
            });
        }
        next
    }

    fn unprojected(
        &mut self,
        site: &SyntaxNode,
        rule: &VisualRule<'_>,
        when: &ast::WhenBlock,
        missing: Missing,
        reported: &mut BTreeSet<(usize, u32)>,
    ) {
        if missing.local | missing.blocked == 0 {
            return;
        }
        let Some(condition) = when.condition() else {
            return;
        };
        if rule.bindings.guard(condition.clone(), &|_| None) == Some(false) {
            return;
        }
        let unreachable = |states| {
            rule.bindings.guard(condition.clone(), &|bit| {
                (states & bit != 0).then_some(false)
            }) == Some(false)
        };
        if unreachable(missing.local) {
            if reported.insert(rule.source.at(when.syntax())) {
                self.emit("unprojected_control_pseudo", site, format!("`when {}` needs a pseudo-state unavailable here. Style the projecting part or use @visual_from", condition.syntax().text().trim()));
            }
        } else if missing.blocked != 0 && unreachable(missing.local | missing.blocked) {
            if reported.insert(rule.source.at(when.syntax())) {
                self.emit("dead_hit_none_pseudo", site, format!("`when {}` cannot receive pointer feedback under hit: .none. Move it to a hit target or use @visual_from", condition.syntax().text().trim()));
            }
        } else {
            for when in when
                .items()
                .filter_map(|item| ast::WhenBlock::cast(item.syntax().clone()))
            {
                self.unprojected(site, rule, &when, missing, reported);
            }
        }
    }
}
