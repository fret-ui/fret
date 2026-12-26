//! Source lint traversal for `@fret(1)`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod anti_bypass;
mod control_projection;
mod craft;
mod design_tokens;
pub(in crate::typecheck) mod events;
mod frame_control;
mod inout_shadow_state;
mod length_tokens;
mod loop_keys;
mod presentation_cost;
mod rtl;
mod sizing;
mod skins;
mod surfaces;
mod text_layout;
mod visual;

use std::collections::{BTreeMap, BTreeSet};

use length_tokens::LengthTokens;
use presentation_cost::dynamic_gradient;
use rtl::rtl_package;
use sizing::{Axis, LayoutProps, Size, Sizing, main_axis, node_size, positive_aspect_ratio};
use visual::{Handles, VisualContext};

use fret_syntax::ast::{self, AstNode, Expr};
use fret_syntax::{BuiltinDirective, SyntaxKind as K, SyntaxNode};

use crate::{CompilerDiagnostic, PackageManifest, catalog::PackageCatalogs, linker::LinkedProgram};

use super::super::nodes::{Controller, RootController, controller_stale_config_alias};
use super::{
    CAP_LAYOUT, CAP_PAINT, CAP_TYPOGRAPHY, Source, actual, actual_value, branches, directives, dot,
    has_directive, key, literal, measure, milliseconds, name, named_argument, property_caps,
    slots::{Fill, fills, flow_roots, slot_name},
    ungroup,
};

struct Lints<'a, 'd> {
    source: Source<'a>,
    manifest: &'a PackageManifest,
    catalogs: &'a PackageCatalogs,
    length_tokens: &'a LengthTokens<'a>,
    path: &'a str,
    repeated: Vec<(u32, u32)>,
    check_composition: bool,
    reported_states: BTreeSet<(&'static str, u32)>,
    diagnostics: &'d mut Vec<CompilerDiagnostic>,
}

impl Lints<'_, '_> {
    fn enabled(&self, rule: &str) -> bool {
        self.manifest.lints.effective_level(rule) != Some(crate::LintLevel::Allow)
    }

    fn diagnostic(
        &self,
        rule: &str,
        node: &SyntaxNode,
        message: impl Into<String>,
    ) -> Option<CompilerDiagnostic> {
        let range = node.range();
        CompilerDiagnostic::from_lint(
            &self.manifest.lints,
            rule,
            self.path,
            Some((range.start, range.end)),
            message,
        )
    }

    fn emit(&mut self, rule: &str, node: &SyntaxNode, message: impl Into<String>) {
        let diagnostic = self.diagnostic(rule, node, message);
        self.diagnostics.extend(diagnostic);
    }

    fn in_repeated_scope(&self, node: &SyntaxNode) -> bool {
        let range = node.range();
        let at = self
            .repeated
            .partition_point(|(start, _)| *start <= range.start);
        at.checked_sub(1)
            .and_then(|index| self.repeated.get(index))
            .is_some_and(|(_, end)| range.end <= *end)
    }
}

fn merged_ranges(mut spans: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    spans.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in spans {
        if let Some((_, previous_end)) = merged.last_mut()
            && start <= *previous_end
        {
            *previous_end = (*previous_end).max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn component_call<'a>(
    source: Source<'a>,
    node: &ast::Node,
) -> Option<(Source<'a>, ast::Component)> {
    let (source, definition) = source.resolve(&name(node.name()?))?;
    Some((source, ast::Component::cast(definition.clone())?))
}

fn component_root(component: &ast::Component) -> Option<ast::Node> {
    let mut roots = flow_roots(component.body()?.syntax());
    if roots.len() == 1 { roots.pop() } else { None }
}

fn scroll_axes(node: &ast::Node) -> [bool; 2] {
    match actual(node, "axis").as_ref().and_then(dot).as_deref() {
        Some("x") => [true, false],
        Some("y") => [false, true],
        Some("both") => [true, true],
        // A computed axis can scroll in either dimension. A missing axis defaults to y.
        _ => [actual(node, "axis").is_some(), true],
    }
}

fn shrinkable_scroll_child(mut source: Source<'_>, mut node: ast::Node, axes: [bool; 2]) -> bool {
    let mut caller = LayoutProps::default();
    for _ in 0..64 {
        let props = LayoutProps::resolve(source, &node, &caller);
        if let Some((callee_source, callee)) = component_call(source, &node) {
            let Some(root) = component_root(&callee) else {
                return false;
            };
            caller = props;
            source = callee_source;
            node = root;
            continue;
        }
        let sizes = Axis::BOTH.map(|axis| props.size(axis));
        return matches!(
            node.name().map(name).as_deref(),
            Some(
                "row"
                    | "col"
                    | "flow"
                    | "grid"
                    | "grid_lanes"
                    | "stack"
                    | "frame"
                    | "box"
                    | "scroll_view"
            )
        ) && !matches!(props.display().as_deref(), Some("contents" | "none"))
            && sizes.iter().enumerate().any(|(axis, size)| {
                axes[axis]
                    && size.shrinkable()
                    && !(size.kind == Sizing::Auto
                        && sizes[1 - axis].definite()
                        && props
                            .aspect_ratio()
                            .as_ref()
                            .is_some_and(positive_aspect_ratio))
            });
    }
    false
}

#[derive(Clone, Copy)]
struct Parent<'a> {
    node: &'a ast::Node,
    definite: [bool; 2],
    sizing: [Size; 2],
    cross_stretch: [bool; 2],
    has_spread: bool,
    has_grandparent: bool,
}

impl Parent<'_> {
    fn definite(self, axis: Axis) -> bool {
        self.definite[axis as usize]
            && !(main_axis(self.node).is_some_and(|main| main != axis) && wraps_lines(self.node))
    }

    fn cross_stretches(self, axis: Axis) -> bool {
        self.cross_stretch[axis as usize]
    }
}

fn wraps_lines(node: &ast::Node) -> bool {
    let wrap = actual(node, "wrap");
    match wrap.as_ref().and_then(dot).as_deref() {
        Some("nowrap") => false,
        Some("wrap" | "wrap_reverse" | "balance" | "balance_reverse") => true,
        _ if node.name().is_some_and(|tag| name(tag) == "flow") => !is_false(wrap),
        _ => is_true(wrap),
    }
}

fn is_true(expression: Option<Expr>) -> bool {
    expression
        .as_ref()
        .and_then(literal)
        .is_some_and(|value| value.text() == "true")
}

fn is_false(expression: Option<Expr>) -> bool {
    expression
        .as_ref()
        .and_then(literal)
        .is_some_and(|value| value.text() == "false")
}

fn relation_string(expr: Expr) -> bool {
    match ungroup(expr) {
        Some(Expr::Format(_)) => true,
        Some(Expr::Ternary(condition)) => condition.operands().skip(1).any(relation_string),
        Some(Expr::Match(choice)) => choice
            .arms()
            .filter_map(|arm| arm.value())
            .any(relation_string),
        Some(expr) => {
            literal(&expr).is_some_and(|token| matches!(token.kind(), K::String | K::Raw))
        }
        None => false,
    }
}

const RELATION_RULE: &str = "invalid_a11y_relation_ref";
const RELATION_MESSAGE: &str = "accessibility relations require a scoped &handle reference";

fn is_a11y_relation_prop(name: &str) -> bool {
    matches!(
        name,
        "labelled_by"
            | "described_by"
            | "aria_labelled_by"
            | "aria_described_by"
            | "aria_labelledby"
            | "aria_describedby"
            | "aria_errormessage"
    )
}

impl crate::typecheck::Checker<'_> {
    pub(in crate::typecheck) fn lint_relation_type(
        &mut self,
        site: crate::typecheck::Site,
        node: &SyntaxNode,
        property: &str,
        ty: crate::typecheck::Ty,
    ) {
        if is_a11y_relation_prop(property)
            && crate::typecheck::types::base(ty) == crate::typecheck::TY_STRING_ID
        {
            let range = node.range();
            if !self.diagnostics.iter().any(|d| {
                d.code == RELATION_RULE
                    && d.path == self.path(site.module)
                    && d.span == Some((range.start, range.end))
            }) {
                self.lint(site, node, RELATION_RULE, RELATION_MESSAGE);
            }
        }
    }
}

fn container_cross_stretch(node: &ast::Node) -> [bool; 2] {
    let tag = node.name().map(name).unwrap_or_default();
    let stretch_prop = is_true(actual(node, "cross_stretch"))
        || actual(node, "align").as_ref().and_then(dot).as_deref() == Some("stretch");
    let align_x_stretch =
        actual(node, "align_x").as_ref().and_then(dot).as_deref() == Some("stretch");
    let align_y_stretch =
        actual(node, "align_y").as_ref().and_then(dot).as_deref() == Some("stretch");
    match tag.as_str() {
        "row" => [false, stretch_prop || align_y_stretch],
        "col" | "scroll_view" | "scroll" => [stretch_prop || align_x_stretch, false],
        "flow" => match main_axis(node) {
            Some(Axis::Block) => [stretch_prop || align_x_stretch, false],
            _ => [false, stretch_prop || align_y_stretch],
        },
        "grid" | "grid_lanes" => [align_x_stretch, align_y_stretch],
        _ => [false, false],
    }
}

fn has_overlay_dismiss_event(syntax: &SyntaxNode) -> bool {
    syntax.children().filter_map(ast::On::cast).any(|on| {
        on.event()
            .and_then(|event| event.identifier())
            .is_some_and(|id| matches!(id.text(), "dismiss" | "open_change" | "close"))
    })
}

fn subtree_has_close_route(syntax: &SyntaxNode) -> bool {
    for desc in syntax.descendants() {
        if let Some(part) = ast::PartSpec::cast(desc.clone())
            && key(part.name()).as_deref() == Some("close")
        {
            return true;
        }
        if let Some(on) = ast::On::cast(desc)
            && on
                .event()
                .and_then(|event| event.identifier())
                .is_some_and(|id| {
                    matches!(
                        id.text(),
                        "dismiss" | "open_change" | "close" | "press" | "activate" | "click"
                    )
                })
        {
            return true;
        }
    }
    false
}

fn count_exclusive_parts(syntax: &SyntaxNode, target: &str) -> (usize, Option<SyntaxNode>) {
    match syntax.kind() {
        K::IfNode | K::MatchNode => branches(syntax)
            .map(|branch| branch.map_or((0, None), |body| count_exclusive_parts(&body, target)))
            .max_by_key(|(count, _)| *count)
            .unwrap_or((0, None)),
        K::Node => {
            let Some(node) = ast::Node::cast(syntax.clone()) else {
                return (0, None);
            };
            let mut total = 0usize;
            let mut duplicate = None;
            for part in node.parts() {
                if key(part.name()).as_deref() == Some(target) {
                    total += 1;
                    if total == 2 && duplicate.is_none() {
                        duplicate = Some(part.syntax().clone());
                    }
                }
            }
            if let Some(body) = node.body() {
                let (child_count, child_dup) = count_exclusive_parts(body.syntax(), target);
                if total == 1 && child_count >= 1 && duplicate.is_none() {
                    duplicate = child_dup.or_else(|| Some(body.syntax().clone()));
                } else if duplicate.is_none() {
                    duplicate = child_dup;
                }
                total += child_count;
            }
            (total, duplicate)
        }
        K::ComponentBody | K::Body | K::NodeBody | K::FillSlot | K::Slot => {
            let mut total = 0usize;
            let mut duplicate = None;
            for child in syntax.children() {
                let (count, child_dup) = count_exclusive_parts(&child, target);
                if total == 1 && count >= 1 && duplicate.is_none() {
                    duplicate = child_dup.or(Some(child));
                } else if duplicate.is_none() {
                    duplicate = child_dup;
                }
                total += count;
            }
            (total, duplicate)
        }
        _ => (0, None),
    }
}

fn split_pane_root_violation(syntax: &SyntaxNode) -> Option<SyntaxNode> {
    match syntax.kind() {
        K::Node => {
            let node = ast::Node::cast(syntax.clone())?;
            if wraps_lines(&node) {
                return Some(node.syntax().clone());
            }
            None
        }
        K::IfNode | K::MatchNode => branches(syntax)
            .flatten()
            .find_map(|body| split_pane_root_violation(&body)),
        K::ComponentBody | K::Body => syntax
            .children()
            .find_map(|child| split_pane_root_violation(&child)),
        _ => None,
    }
}

fn inline_margin(source: Source<'_>, node: &ast::Node) -> bool {
    [
        "margin",
        "margin_x",
        "margin_start",
        "margin_end",
        "margin_left",
        "margin_right",
    ]
    .into_iter()
    .filter_map(|property| actual(node, property))
    .any(|value| measure(source, &value).is_none_or(|(number, _)| number != 0.0))
}

fn sibling_supports(source: Source<'_>, child: &ast::Node, parent: &ast::Node, axis: Axis) -> bool {
    parent.items().any(|item| match item.syntax().kind() {
        K::Node => ast::Node::cast(item.syntax().clone()).is_some_and(|sibling| {
            if sibling.syntax().range() == child.syntax().range()
                || has_directive(&sibling, BuiltinDirective::Portal)
            {
                return false;
            }
            let props = LayoutProps::resolve(source, &sibling, &LayoutProps::default());
            let size = node_size(source, &sibling, &props, axis, main_axis(parent));
            if size.always_positive_basis {
                return true;
            }
            match sibling.name().map(name).as_deref() {
                Some("text" | "rich_text" | "image" | "icon") => sibling
                    .actuals()
                    .iter()
                    .flat_map(ast::Actuals::arguments)
                    .next()
                    .and_then(|argument| actual_value(&argument))
                    .and_then(|value| literal(&value))
                    .and_then(|token| fret_syntax::decode_string_literal(token.text()))
                    .is_none_or(|text| !text.is_empty()),
                _ => sibling.items().any(|item| {
                    matches!(
                        item.syntax().kind(),
                        K::Node | K::Slot | K::ForNode | K::IfNode | K::MatchNode
                    )
                }),
            }
        }),
        // A projected or conditional sibling can supply intrinsic size.
        K::Slot | K::ForNode | K::IfNode | K::MatchNode => true,
        _ => false,
    })
}

fn split_bounds(source: Source<'_>, expression: Expr) -> bool {
    let Some(Expr::Record(value)) = ungroup(expression) else {
        return true;
    };
    let mut min = false;
    let mut max = false;
    let has_spread = value.spreads().next().is_some();
    for field in value.fields() {
        match key(field.key()).as_deref() {
            Some("min") => min = true,
            Some("max") => {
                max = field.value().is_some_and(|value| {
                    dot(&value).as_deref() != Some("unbounded")
                        && measure(source, &value).is_none_or(|(_, unit)| unit != "%")
                });
                if !max {
                    return false;
                }
            }
            _ => {}
        }
    }
    has_spread || (min && max)
}

fn builtin_role(tag: &str) -> Option<&'static str> {
    let tag = tag.rsplit("::").next()?.to_ascii_lowercase();
    Some(match tag.as_str() {
        "button" | "basebutton" | "base_button" | "iconbutton" | "icon_button" => "button",
        "checkbox" | "check_box" => "checkbox",
        "switch" | "toggle" => "switch",
        "slider" | "scrubnumber" | "scrub_number" => "slider",
        "textinput" | "text_input" | "secrettextinput" | "secret_text_input" | "textbox" => {
            "textbox"
        }
        "combobox" | "combo_box" => "combobox",
        "radiobutton" | "radio_button" => "radio",
        "tab" | "tabbutton" => "tab",
        _ => return None,
    })
}

fn decorative(node: &ast::Node) -> bool {
    actual(node, "a11y").as_ref().and_then(dot).as_deref() == Some("decorative")
        || is_true(actual(node, "aria_hidden"))
}

fn explicit_role(node: &ast::Node) -> Option<String> {
    ["role", "aria_role", "a11y_role"]
        .into_iter()
        .find_map(|property| actual(node, property))
        .or_else(|| {
            let Expr::Record(record) = ungroup(actual(node, "a11y")?)? else {
                return None;
            };
            record
                .fields()
                .find(|field| key(field.key()).as_deref() == Some("role"))?
                .value()
        })
        .as_ref()
        .and_then(dot)
}

fn node_role(source: Source<'_>, node: &ast::Node) -> Option<String> {
    if decorative(node) {
        return None;
    }
    if let Some(role) = explicit_role(node) {
        return builtin_role(&role).map(str::to_owned);
    }
    let tag = name(node.name()?);
    if let Some((_, component)) = source.resolve(&tag) {
        let controller = ast::Component::cast(component.clone())?
            .wraps()?
            .controller()
            .map(name)?;
        return builtin_role(&controller).map(str::to_owned);
    }
    builtin_role(&tag).map(str::to_owned)
}

fn pointer_handler(node: &ast::Node) -> bool {
    node.items()
        .filter_map(|item| ast::On::cast(item.syntax().clone()))
        .any(|on| {
            on.event()
                .and_then(|event| event.identifier())
                .is_some_and(|event| {
                    matches!(
                        event.text(),
                        "press" | "activate" | "click" | "tap" | "pointer_down" | "pointer_up"
                    )
                })
        })
}

fn interactive_role(node: &ast::Node) -> bool {
    explicit_role(node).is_some_and(|role| {
        matches!(
            role.as_str(),
            "button"
                | "link"
                | "checkbox"
                | "switch"
                | "radio"
                | "textbox"
                | "textarea"
                | "spinbutton"
                | "spin_button"
                | "slider"
                | "splitter"
                | "scrollbar"
                | "combobox"
                | "option"
                | "tab"
                | "menuitem"
                | "menu_item"
                | "menuitemcheckbox"
                | "menu_item_checkbox"
                | "menuitemradio"
                | "menu_item_radio"
        )
    })
}

fn leaf_controller(controller: Option<Controller>) -> bool {
    matches!(
        controller,
        Some(
            Controller::Button
                | Controller::HoldButton
                | Controller::TextEdit
                | Controller::Toggle
                | Controller::Switch
                | Controller::Checkbox
                | Controller::Rating
                | Controller::ScrollBar
                | Controller::MenuItem
                | Controller::MenuItemCheckbox
                | Controller::MenuItemRadio
                | Controller::InputCapture
        )
    )
}

fn composite_target(controller: Option<Controller>) -> bool {
    matches!(
        controller,
        Some(
            Controller::Slider
                | Controller::DragNumber
                | Controller::PinInput
                | Controller::Select
                | Controller::Combobox
                | Controller::Autocomplete
                | Controller::CheckboxGroup
                | Controller::RadioGroup
                | Controller::ToggleGroup
                | Controller::Tabs
                | Controller::Listbox
                | Controller::TreeView
                | Controller::RadialMenu
        )
    )
}

fn native_controller(component: &ast::Component) -> Option<Controller> {
    match RootController::declared(component)? {
        RootController::Native(controller) => Some(controller),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
enum InteractivePart<T> {
    #[default]
    None,
    Root,
    Part(T),
}

impl InteractivePart<String> {
    fn borrowed(&self) -> InteractivePart<&str> {
        match self {
            Self::None => InteractivePart::None,
            Self::Root => InteractivePart::Root,
            Self::Part(name) => InteractivePart::Part(name),
        }
    }
}

fn named_part(node: &ast::Node, part_name: &str) -> Option<InteractivePart<String>> {
    for part in node.parts() {
        if key(part.name()).as_deref() == Some(part_name) {
            return Some(
                key(part.inner_part()).map_or(InteractivePart::Root, InteractivePart::Part),
            );
        }
    }
    for part in node.body().iter().flat_map(ast::NodeBody::exported_parts) {
        if key(part.name()).as_deref() == Some(part_name) {
            return key(part.inner_part()).map(InteractivePart::Part);
        }
    }
    None
}

fn slot_has_part(slot: &ast::Slot, part: &str) -> bool {
    slot.arguments().is_some_and(|args| {
        args.arguments().any(|arg| {
            key(arg.key()).as_deref() == Some("part") && key(arg.part()).as_deref() == Some(part)
        })
    })
}

fn has_child_trigger(source: Source<'_>, syntax: &SyntaxNode) -> bool {
    if let Some(node) = ast::Node::cast(syntax.clone()) {
        if named_part(&node, "trigger").is_some() {
            return true;
        }
        let controller = component_call(source, &node).map_or_else(
            || node.name().and_then(|tag| Controller::for_tag(&name(tag))),
            |(_, component)| native_controller(&component),
        );
        return controller.is_none()
            && node
                .body()
                .is_some_and(|body| has_child_trigger(source, body.syntax()));
    }
    ast::Slot::cast(syntax.clone()).is_some_and(|slot| slot_has_part(&slot, "trigger"))
        || syntax
            .children()
            .any(|child| has_child_trigger(source, &child))
}

#[derive(Clone, Copy, Default)]
struct ControlLocation<'a> {
    wrapped_root: Option<Controller>,
    part: InteractivePart<&'a str>,
}

impl ControlLocation<'_> {
    fn owns_slot(self, slot: &ast::Slot) -> bool {
        match self.part {
            InteractivePart::None => false,
            InteractivePart::Root => true,
            InteractivePart::Part(part) => slot_has_part(slot, part),
        }
    }

    fn with_slot_root(mut self, owns_root: bool) -> Self {
        if owns_root {
            self.part = InteractivePart::Root;
        }
        self
    }
}

struct Interaction<'a> {
    owner: bool,
    target: bool,
    forwarded: InteractivePart<String>,
    descendants: ControlLocation<'a>,
}

fn interaction<'a>(
    source: Source<'_>,
    node: &ast::Node,
    is_call: bool,
    location: ControlLocation<'a>,
) -> Interaction<'a> {
    let native = location.wrapped_root.or_else(|| {
        (!is_call)
            .then(|| Controller::for_tag(&node.name().map(name)?))
            .flatten()
    });
    let native_part = match native {
        Some(Controller::CheckboxGroup | Controller::RadioGroup | Controller::ToggleGroup) => {
            Some("item")
        }
        Some(
            Controller::Button
            | Controller::HoldButton
            | Controller::Toggle
            | Controller::Switch
            | Controller::Checkbox
            | Controller::InputCapture,
        ) if named_part(node, "trigger").is_some()
            || node
                .body()
                .is_some_and(|body| has_child_trigger(source, body.syntax())) =>
        {
            Some("trigger")
        }
        _ => None,
    };
    let assigned = match location.part {
        InteractivePart::Root => Some(InteractivePart::Root),
        InteractivePart::Part(part) => named_part(node, part),
        InteractivePart::None => None,
    }
    .or_else(|| native_part.and_then(|part| named_part(node, part)));
    let native_root_owner = native_part.is_none() && leaf_controller(native);
    let focusable_action = !is_call
        && pointer_handler(node)
        && (is_true(actual(node, "focusable"))
            || actual(node, "focus_mode")
                .as_ref()
                .and_then(dot)
                .is_some_and(|mode| matches!(mode.as_str(), "all" | "click" | "accessibility")));
    let exposed = !decorative(node) && !has_directive(node, BuiltinDirective::AttachTo);
    let explicit_action = interactive_role(node) || focusable_action;
    let owner = exposed
        && (native_root_owner
            || explicit_action
            || matches!(assigned, Some(InteractivePart::Root)));
    let forwarded = if is_call && exposed {
        assigned.unwrap_or_else(|| match native_part {
            Some(part) => InteractivePart::Part(part.to_owned()),
            None if native_root_owner => InteractivePart::Root,
            None => InteractivePart::None,
        })
    } else {
        InteractivePart::None
    };
    let part = match (owner, native_part, native, location.part) {
        (false, Some(part), _, _) | (false, None, None, InteractivePart::Part(part)) => {
            InteractivePart::Part(part)
        }
        _ => InteractivePart::None,
    };
    Interaction {
        owner,
        target: exposed && (explicit_action || leaf_controller(native) || composite_target(native)),
        forwarded,
        descendants: ControlLocation {
            wrapped_root: None,
            part,
        },
    }
}

#[derive(Clone, Copy, Default)]
struct ChildContext {
    scroll_axes: [bool; 2],
    interactive_ancestor: bool,
}

impl ChildContext {
    fn merge(&mut self, other: Self) {
        self.interactive_ancestor |= other.interactive_ancestor;
        for (axis, inherited) in self.scroll_axes.iter_mut().zip(other.scroll_axes) {
            *axis |= inherited;
        }
    }

    fn inside_native(mut self, node: &ast::Node, props: &LayoutProps<'_>) -> Self {
        if props.display().as_deref() != Some("contents") {
            self.scroll_axes = if node.name().map(name).as_deref() == Some("scroll_view") {
                scroll_axes(node)
            } else {
                [false; 2]
            };
        }
        self
    }
}

fn virtual_loop(node: &SyntaxNode) -> bool {
    ast::ForNode::cast(node.clone())
        .and_then(|loop_node| loop_node.source())
        .and_then(|source| source.virtualization())
        .is_some()
}

struct FillScope<'a, 's> {
    source: Source<'a>,
    fills: &'s [Fill],
    outer: Option<&'s Self>,
    location: ControlLocation<'s>,
    caller_props: &'s LayoutProps<'a>,
}

impl FillScope<'_, '_> {
    fn projected_fill(&self, name: &str) -> Option<&Fill> {
        let fill = self.fills.iter().find(|fill| fill.name == name)?;
        if let Some(slot) = fill.delegation()
            && slot.body().is_none()
        {
            self.outer?.projected_fill(&slot_name(slot.syntax()))?;
        }
        Some(fill)
    }
}

#[derive(Clone, Copy)]
struct CompositionFlow<'a, 's> {
    context: ChildContext,
    location: ControlLocation<'s>,
    caller_props: &'s LayoutProps<'a>,
    find_target: bool,
    depth: usize,
}

#[derive(Clone, Copy, Default)]
struct SlotContext {
    inherited: ChildContext,
    owns_root: bool,
}

struct Composition {
    slots: BTreeMap<String, SlotContext>,
    has_target: bool,
    remaining: usize,
}

impl Composition {
    fn inspect_component<'a>(
        &mut self,
        source: Source<'a>,
        component: &ast::Component,
        scope: &FillScope<'a, '_>,
        mut flow: CompositionFlow<'a, '_>,
    ) {
        if flow.depth >= 64 {
            return;
        }
        flow.depth += 1;
        flow.location.wrapped_root = native_controller(component);
        if let Some(body) = component.body() {
            self.inspect(source, body.syntax(), scope, flow);
        }
    }

    fn inspect<'a>(
        &mut self,
        source: Source<'a>,
        syntax: &SyntaxNode,
        scope: &FillScope<'a, '_>,
        mut flow: CompositionFlow<'a, '_>,
    ) {
        let Some(remaining) = self.remaining.checked_sub(1) else {
            return;
        };
        self.remaining = remaining;
        match syntax.kind() {
            K::Node => {
                let Some(node) = ast::Node::cast(syntax.clone()) else {
                    return;
                };
                if has_directive(&node, BuiltinDirective::Portal) {
                    flow.context = ChildContext::default();
                    flow.find_target = false;
                }
                let callee = component_call(source, &node);
                let target = interaction(source, &node, callee.is_some(), flow.location);
                self.has_target |= flow.find_target && target.target;
                flow.context.interactive_ancestor |= target.owner;
                flow.location = target.descendants;
                if let Some((callee_source, callee)) = callee {
                    let fills = fills(&node);
                    if !fills.is_empty() || flow.find_target && !self.has_target {
                        let nested = FillScope {
                            source,
                            fills: &fills,
                            outer: Some(scope),
                            location: flow.location,
                            caller_props: flow.caller_props,
                        };
                        let props = LayoutProps::resolve(source, &node, flow.caller_props);
                        self.inspect_component(
                            callee_source,
                            &callee,
                            &nested,
                            CompositionFlow {
                                location: ControlLocation {
                                    part: target.forwarded.borrowed(),
                                    ..Default::default()
                                },
                                caller_props: &props,
                                ..flow
                            },
                        );
                    }
                } else if let Some(body) = node.body() {
                    let props = LayoutProps::resolve(source, &node, flow.caller_props);
                    flow.context = flow.context.inside_native(&node, &props);
                    self.inspect(source, body.syntax(), scope, flow);
                }
            }
            K::Slot | K::SlotDelegation => {
                let slot = ast::Slot::cast(syntax.clone());
                let owns_root = slot.as_ref().map_or_else(
                    || matches!(flow.location.part, InteractivePart::Root),
                    |slot| flow.location.owns_slot(slot),
                );
                let name = slot_name(syntax);
                if let Some(fill) = scope.projected_fill(&name) {
                    if let Some(outer) = scope.outer {
                        for syntax in &fill.nodes {
                            self.inspect(
                                scope.source,
                                syntax,
                                outer,
                                CompositionFlow {
                                    location: scope.location.with_slot_root(owns_root),
                                    caller_props: scope.caller_props,
                                    ..flow
                                },
                            );
                        }
                    } else {
                        // The local walk diagnoses the caller's own nodes at their source sites.
                        let context = self.slots.entry(name).or_default();
                        context.inherited.merge(flow.context);
                        context.owns_root |= owns_root;
                    }
                } else if let Some(body) = slot.and_then(|slot| slot.body()).or_else(|| {
                    ast::SlotDelegation::cast(syntax.clone()).and_then(|slot| slot.body())
                }) {
                    flow.location = flow.location.with_slot_root(owns_root);
                    self.inspect(source, body.syntax(), scope, flow);
                }
            }
            K::Body
            | K::NodeBody
            | K::ComponentBody
            | K::IfNode
            | K::ElseNode
            | K::MatchNode
            | K::NodeArm
            | K::ForNode => {
                if virtual_loop(syntax) {
                    flow.context.scroll_axes = [false; 2];
                }
                for child in syntax.children() {
                    self.inspect(source, &child, scope, flow);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
struct Layout<'a> {
    parent: Option<Parent<'a>>,
    context: ChildContext,
    location: ControlLocation<'a>,
    visual: VisualContext<'a>,
    rtl: bool,
    split: bool,
    component_has_open_dismiss: bool,
    enclosing_controller: Option<Controller>,
}

impl Lints<'_, '_> {
    fn walk_layout(&mut self, container: &SyntaxNode, layout: Layout<'_>) {
        for child in container.children() {
            match child.kind() {
                K::Node => {
                    if let Some(node) = ast::Node::cast(child) {
                        self.node(&node, layout);
                    }
                }
                K::Body
                | K::IfNode
                | K::ElseNode
                | K::MatchNode
                | K::NodeArm
                | K::ForNode
                | K::Slot
                | K::SlotDelegation
                | K::FillSlot => {
                    let mut child_layout = layout;
                    if let Some(slot) = ast::Slot::cast(child.clone()) {
                        child_layout.location = layout
                            .location
                            .with_slot_root(layout.location.owns_slot(&slot));
                    }
                    if virtual_loop(&child) {
                        child_layout.context.scroll_axes = [false; 2];
                    }
                    self.walk_layout(&child, child_layout);
                }
                _ => {}
            }
        }
    }

    fn node<'a>(&mut self, node: &'a ast::Node, mut layout: Layout<'a>) {
        for arg in node.actuals().iter().flat_map(ast::Actuals::arguments) {
            if key(arg.key()).as_deref().is_some_and(is_a11y_relation_prop)
                && let Some(expr) = actual_value(&arg)
                && relation_string(expr.clone())
            {
                let site = expr.syntax();
                let range = site.range();
                if !self.diagnostics.iter().any(|d| {
                    d.code == RELATION_RULE
                        && d.path == self.path
                        && d.span == Some((range.start, range.end))
                }) {
                    self.emit(RELATION_RULE, site, RELATION_MESSAGE);
                }
            }
        }
        let is_portal = has_directive(node, BuiltinDirective::Portal);
        if is_portal {
            layout.parent = None;
            layout.context = ChildContext::default();
            layout.split = false;
        }
        let source = self.source;
        let tag = node.name().map(name).unwrap_or_default();
        let parent = layout.parent;
        let parent_main = parent.and_then(|parent| main_axis(parent.node));
        let caller_props = LayoutProps::default();
        let props = LayoutProps::resolve(source, node, &caller_props);
        let sizes = Axis::BOTH.map(|axis| node_size(source, node, &props, axis, parent_main));
        let mut definite = Axis::BOTH.map(|axis| match sizes[axis as usize].kind {
            Sizing::Fixed => true,
            Sizing::Stretch | Sizing::Relative => parent.is_none_or(|parent| parent.definite(axis)),
            Sizing::Auto => {
                parent.is_some_and(|parent| parent.definite(axis) && parent.cross_stretches(axis))
            }
            _ => false,
        });
        let site = node.syntax();
        if layout.context.scroll_axes.into_iter().any(|axis| axis)
            && shrinkable_scroll_child(source, node.clone(), layout.context.scroll_axes)
        {
            self.emit(
                "shrinkable_scroll_child",
                site,
                "give this scroll content container .fit or a definite size on each scroll axis",
            );
        }
        if Controller::for_tag(&tag) == Some(Controller::SplitPane) && wraps_lines(node) {
            self.emit(
                "incompatible_controller_topology",
                site,
                "SplitPane requires a non-wrapping linear layout instead of wrap: true",
            );
        }
        if is_portal && !layout.component_has_open_dismiss {
            let open_arg = node
                .actuals()
                .iter()
                .flat_map(ast::Actuals::arguments)
                .find(|arg| key(arg.key()).as_deref() == Some("open"));
            let portal_open = directives(node)
                .filter(|d| d.builtin() == Some(BuiltinDirective::Portal))
                .find_map(|d| named_argument(&d, "open"));
            let readonly_dynamic_open = open_arg
                .as_ref()
                .and_then(|arg| {
                    let writable = arg.binding().is_some_and(|b| {
                        matches!(
                            b.mode(),
                            Some(ast::BindingMode::Write | ast::BindingMode::Forward)
                        )
                    });
                    if writable {
                        return None;
                    }
                    let expr = actual_value(arg)?;
                    let static_bool =
                        literal(&expr).is_some_and(|tok| matches!(tok.text(), "true" | "false"));
                    (!static_bool).then_some(arg.syntax().clone())
                })
                .or_else(|| {
                    let expr = portal_open?;
                    let static_bool =
                        literal(&expr).is_some_and(|tok| matches!(tok.text(), "true" | "false"));
                    (!static_bool).then_some(expr.syntax().clone())
                });
            // An explicitly non-dismissible busy modal is released by its host.
            let busy_barrier = is_true(actual(node, "aria_busy"))
                && is_false(actual(node, "dismiss_on_escape"))
                && is_false(actual(node, "dismiss_on_backdrop"))
                && actual(node, "layer")
                    .is_some_and(|value| dot(&value).as_deref() == Some("modal"));
            if let Some(open_site) = readonly_dynamic_open
                && !busy_barrier
                && !is_true(actual(node, "delegate_dismiss"))
                && !is_true(actual(node, "delegate_close"))
                && !node.body().is_some_and(|body| {
                    has_overlay_dismiss_event(body.syntax())
                        || subtree_has_close_route(body.syntax())
                })
            {
                self.emit(
                    "overlay_dismiss_deadlock",
                    &open_site,
                    "portal binds read-only open without a dismiss handler or close action",
                );
            }
        }
        if let Some(ratio) = props.aspect_ratio()
            && !literal(&ratio.1).is_some_and(|value| value.text() == "null")
        {
            if definite.into_iter().all(|v| v) {
                let ratio_site = props
                    .aspect_ratio
                    .as_ref()
                    .map_or(site, |(_, value)| value.syntax());
                self.emit("aspect_ratio_overconstrained", ratio_site, "both axes already have definite sizes, so aspect_ratio cannot derive either axis");
            } else if positive_aspect_ratio(&ratio) {
                if definite[0] && sizes[1].kind == Sizing::Auto {
                    definite[1] = true;
                }
                if definite[1] && sizes[0].kind == Sizing::Auto {
                    definite[0] = true;
                }
            }
        }
        if let Some(parent) = parent {
            let spacer_collapse = tag == "spacer"
                && parent_main.is_some_and(|axis| {
                    sizes[axis as usize].empty_stretch()
                        && !parent.has_spread
                        && (parent.sizing[axis as usize].may_be_fit
                            || (parent.sizing[axis as usize].kind == Sizing::Auto
                                && !parent.definite(axis)
                                && parent.has_grandparent))
                });
            if spacer_collapse
                || Axis::BOTH.into_iter().any(|axis| {
                    sizes[axis as usize].empty_stretch()
                        && parent.sizing[axis as usize].may_be_fit
                        && !sibling_supports(source, node, parent.node, axis)
                })
            {
                self.emit("empty_stretch_in_fit", site, "a stretch child has no minimum or intrinsic sibling size inside this .fit parent");
            }
            if main_axis(parent.node) != Some(Axis::Inline)
                && is_true(actual(node, "truncate"))
                && inline_margin(source, node)
            {
                self.emit(
                    "truncate_with_inline_margin",
                    site,
                    "inline margin reduces the content width available for ellipsis truncation",
                );
            }
        }
        if tag == "scroll_view" {
            let scroll = actual(node, "axis").as_ref().and_then(dot);
            let unbounded = Axis::BOTH
                .into_iter()
                .filter(|axis| match scroll.as_deref() {
                    Some("both") => true,
                    Some("x") => *axis == Axis::Inline,
                    _ => *axis == Axis::Block,
                })
                .any(|axis| {
                    let size = sizes[axis as usize];
                    !definite[axis as usize]
                        && !size.always_bounded
                        && (size.may_be_fit
                            || parent.is_some_and(|parent| {
                                parent.sizing[axis as usize].may_be_fit
                                    && !parent.sizing[axis as usize].always_bounded
                            }))
                });
            if unbounded {
                self.emit(
                    "unbounded_scroll_viewport",
                    site,
                    "provide a finite bound on the viewport's scroll axis",
                );
            }
        }
        if let Some(split) = actual(node, "split_scope") {
            if layout.split || !split_bounds(source, split.clone()) {
                self.emit("split_scope_unbounded_lead", split.syntax(), "give the split scope explicit bounds and avoid nesting split scopes on the same layout spine");
            }
            layout.split = true;
        }
        let callee = component_call(source, node);
        self.check_surface(node, &tag, &layout, callee.as_ref());
        if callee.is_none() {
            self.frame_control_children(node, &tag);
        }
        layout.rtl = self.physical_node(
            node,
            callee.as_ref().map(|(_, component)| component),
            layout.rtl,
        );
        let role = node_role(source, node);
        if let Some(role) = &role
            && parent.is_some_and(|parent| node_role(source, parent.node).as_ref() == Some(role))
        {
            self.emit(
                "redundant_accessible_role",
                site,
                "this control repeats the interactive accessibility role of its wrapper",
            );
        }
        let hit = actual(node, "hit").as_ref().and_then(dot);
        if !matches!(hit.as_deref(), Some("none" | "passthrough"))
            && (role.is_some() || pointer_handler(node))
            && sizes.into_iter().any(Size::short_touch_target)
        {
            self.emit(
                "small_coarse_touch_target",
                site,
                "this interactive target is smaller than 44dp on at least one axis",
            );
        }
        if callee.is_none() {
            let owner = if named_part(node, "trigger").is_some() {
                layout.enclosing_controller
            } else {
                layout.location.wrapped_root
            };
            self.primitive_press(node, &tag, owner);
        }
        let target = interaction(source, node, callee.is_some(), layout.location);
        let interactive = target.owner || pointer_handler(node);
        self.text_layout(node, &tag, interactive, parent.map(|parent| parent.node));
        layout.visual = self.visual_rules(
            node,
            &tag,
            callee
                .as_ref()
                .map(|(origin, component)| (*origin, component)),
            interactive,
            layout.visual,
        );
        let find_target = layout.context.interactive_ancestor && !target.target;
        let mut composition = Composition {
            slots: BTreeMap::new(),
            has_target: false,
            remaining: 8192,
        };
        let supplied = callee.as_ref().map(|_| fills(node));
        if let Some(((callee_source, callee), supplied)) = callee.as_ref().zip(supplied.as_deref())
            && (find_target || !supplied.is_empty())
        {
            let mut context = layout.context;
            context.interactive_ancestor |= target.owner;
            composition.inspect_component(
                *callee_source,
                callee,
                &FillScope {
                    source,
                    fills: supplied,
                    outer: None,
                    location: target.descendants,
                    caller_props: &caller_props,
                },
                CompositionFlow {
                    context,
                    location: ControlLocation {
                        part: target.forwarded.borrowed(),
                        ..Default::default()
                    },
                    caller_props: &props,
                    find_target,
                    depth: 0,
                },
            );
        }
        if layout.context.interactive_ancestor && (target.target || composition.has_target) {
            self.emit(
                "nested_interactive_control",
                site,
                "place independent interactive controls beside the ancestor action or focus owner",
            );
        }
        layout.location = target.descendants;
        layout.context.interactive_ancestor |= target.owner;
        if props.display().as_deref() != Some("contents") {
            let has_spread = node
                .actuals()
                .is_some_and(|actuals| actuals.spreads().next().is_some());
            layout.parent = Some(Parent {
                node,
                definite,
                sizing: sizes,
                cross_stretch: container_cross_stretch(node),
                has_spread,
                has_grandparent: parent.is_some(),
            });
        }
        if let Some(supplied) = supplied {
            for fill in supplied {
                let mut fill_layout = layout;
                let context = composition
                    .slots
                    .get(&fill.name)
                    .copied()
                    .unwrap_or_default();
                fill_layout.context = context.inherited;
                fill_layout.location = layout.location.with_slot_root(context.owns_root);
                for node in fill.nodes {
                    if let Some(node) = ast::Node::cast(node.clone()) {
                        self.node(&node, fill_layout);
                    } else {
                        let mut child_layout = fill_layout;
                        if virtual_loop(&node) {
                            child_layout.context.scroll_axes = [false; 2];
                        }
                        self.walk_layout(&node, child_layout);
                    }
                }
            }
        } else if let Some(body) = node.body() {
            layout.context = layout.context.inside_native(node, &props);
            self.walk_layout(body.syntax(), layout);
        }
    }
}

pub(super) fn check_source_lints(
    program: &LinkedProgram,
    catalogs: &PackageCatalogs,
    repeated: &BTreeMap<usize, Vec<(u32, u32)>>,
    row_templates: &BTreeSet<(usize, u32)>,
    diagnostics: &mut Vec<CompilerDiagnostic>,
    cache: &crate::CompiledPackageCache,
) {
    let fingerprints = crate::cache::library_lint_fingerprints(program, catalogs, row_templates);
    let mut cached_clean = vec![false; program.packages.len()];
    for (pkg, fp) in fingerprints.iter().enumerate() {
        if let Some(fp) = fp
            && cache
                .lookup_verified_library(*fp)
                .is_some_and(|entry| entry.clean)
        {
            cached_clean[pkg] = true;
        }
    }
    let mut pkg_had_diagnostics = vec![false; program.packages.len()];
    let length_tokens = LengthTokens::new(program);
    let referenced = craft::referenced_skins(program);
    for &module in program.emission_modules() {
        let Some(linked) = program.modules.get(module) else {
            continue;
        };
        let Some(package) = program.packages.get(linked.package) else {
            continue;
        };
        let skip_heavy_lints = cached_clean.get(linked.package).copied().unwrap_or(false);
        let diag_before = diagnostics.len();
        let rtl = rtl_package(&package.manifest);
        let mut lints = Lints {
            source: Source { program, module },
            manifest: &package.manifest,
            catalogs,
            length_tokens: &length_tokens,
            path: &linked.path,
            repeated: merged_ranges(repeated.get(&module).cloned().unwrap_or_default()),
            check_composition: craft::check_composition(&package.manifest),
            reported_states: BTreeSet::new(),
            diagnostics,
        };
        for item in linked.ast.items() {
            let mut conventions = anti_bypass::ComponentConventions::default();
            let square = lints.enabled("non_square_icon_button");
            if let Some(skin) = ast::Skin::cast(item.syntax().clone()) {
                lints.skin_contrast(&skin);
            }
            if lints.check_composition
                && let Some(skin) = ast::Skin::cast(item.syntax().clone())
            {
                if !referenced.contains(&lints.source.at(skin.syntax())) {
                    lints.standalone_skin(&skin);
                } else if skin
                    .visibility()
                    .is_some_and(|visibility| !visibility.is_package())
                {
                    lints.public_skin_transitions(&skin);
                }
            }
            if skip_heavy_lints {
                continue;
            }
            if let Some(component) = ast::Component::cast(item.syntax().clone()) {
                if let Some(depth) = component.max_depths().next()
                    && !component
                        .syntax()
                        .descendants()
                        .filter_map(ast::DirectiveAttachment::cast)
                        .any(|directive| directive.builtin() == Some(BuiltinDirective::Portal))
                {
                    lints.emit(
                        "recursive_component_without_portal",
                        depth.syntax(),
                        "bounded recursive component has no @portal; use a flat @virtual list for scrolling trees",
                    );
                }
                conventions = lints.component_conventions(&component);
                lints.semantic_props(&component);
                lints.redundant_inout_shadow_state(&component);
                let mut component_has_open_dismiss = component.parameters().is_some_and(|params| {
                    params.parameters().any(|param| {
                        matches!(
                            param.mode(),
                            ast::ParamMode::Inout | ast::ParamMode::RequiredInout
                        ) && param.name().map(name).as_deref() == Some("open")
                    })
                });
                if let Some(wraps) = component.wraps()
                    && let Some(controller_name) = wraps.controller().map(name)
                {
                    let bare = controller_name
                        .strip_prefix("headless::")
                        .unwrap_or(&controller_name);
                    if matches!(bare, "Tooltip" | "tooltip" | "HoverCard" | "hover_card") {
                        component_has_open_dismiss = true;
                    }
                }
                if let Some(RootController::Native(controller)) =
                    RootController::declared(&component)
                {
                    for item in component.items() {
                        if let Some(out) = ast::Out::cast(item.syntax().clone())
                            && let Some(out_name) = out.name().map(name)
                            && ((controller.property(&out_name).is_some()
                                && controller.output_type(&out_name).is_none())
                                || controller_stale_config_alias(controller, &out_name).is_some())
                        {
                            lints.emit(
                                "misplaced_controller_config",
                                out.syntax(),
                                "pass controller configuration properties on the wrapped root node instead of declaring an out port",
                            );
                        }
                    }
                    if controller == Controller::SplitPane
                        && let Some(body) = component.body()
                        && let Some(bad_root) = split_pane_root_violation(body.syntax())
                    {
                        lints.emit(
                            "incompatible_controller_topology",
                            &bad_root,
                            "SplitPane requires a non-wrapping linear root layout (row, col, or flow(wrap: false))",
                        );
                    }
                    if matches!(controller, Controller::Overlay | Controller::EdgeOverlay)
                        && let Some(body) = component.body()
                    {
                        for part in ["close", "trigger"] {
                            let (count, dup) = count_exclusive_parts(body.syntax(), part);
                            if count >= 2
                                && let Some(site) = dup
                            {
                                lints.emit(
                                    "overlay_dismiss_deadlock",
                                    &site,
                                    "overlay component declares multiple simultaneous exclusive trigger/close parts",
                                );
                            }
                        }
                    }
                }
                if let Some(body) = component.body() {
                    lints.component_keys(body.syntax());
                    if has_overlay_dismiss_event(body.syntax()) {
                        component_has_open_dismiss = true;
                    }
                    let handles = Handles::new(
                        &component,
                        row_templates.contains(&lints.source.at(component.syntax())),
                    );
                    let enclosing_controller = native_controller(&component);
                    lints.walk_layout(
                        body.syntax(),
                        Layout {
                            parent: None,
                            context: ChildContext::default(),
                            location: ControlLocation {
                                wrapped_root: enclosing_controller,
                                ..Default::default()
                            },
                            visual: VisualContext::root(
                                &handles,
                                lints.declared_visual_control(lints.source, &component),
                            ),
                            rtl,
                            split: false,
                            component_has_open_dismiss,
                            enclosing_controller,
                        },
                    );
                }
            } else if let Some(decl) = ast::Struct::cast(item.syntax().clone()) {
                lints.semantic_choices(
                    &decl,
                    decl.type_params(),
                    decl.fields().filter_map(|field| {
                        Some((
                            key(field.key())?,
                            field.type_expr()?,
                            field.syntax().clone(),
                        ))
                    }),
                );
            } else if rtl {
                if let Some(skin) = ast::Skin::cast(item.syntax().clone())
                    && skin
                        .visibility()
                        .is_some_and(|visibility| !visibility.is_package())
                {
                    lints.physical_skin(&skin);
                } else if item.syntax().kind() == K::ModOverride {
                    lints.physical_mod(item.syntax());
                }
            }
            let check_tokens = matches!(item.syntax().kind(), K::Component | K::Skin)
                && lints.design_tokens_enabled();
            for node in item.syntax().descendants() {
                if check_tokens {
                    lints.design_tokens(&node);
                }
                lints.craft(&node);
                match node.kind() {
                    K::Node => {
                        if let Some(node) = ast::Node::cast(node) {
                            if conventions.copy || conventions.shell || square {
                                lints.button_and_copy(&node, &conventions, square);
                            }
                            for directive in directives(&node)
                                .filter(|d| d.builtin() == Some(BuiltinDirective::Theme))
                            {
                                lints.theme(&node, &directive);
                            }
                        }
                    }
                    K::DirectiveAttachment => {
                        if let Some(directive) = ast::DirectiveAttachment::cast(node) {
                            lints.raw_duration(&directive);
                            if directive.builtin() == Some(BuiltinDirective::Animation) {
                                lints.animation(&directive);
                            }
                        }
                    }
                    K::Track => {
                        if let Some(track) = ast::Track::cast(node) {
                            lints.choreography(&track);
                        }
                    }
                    K::CallExpr if lints.in_repeated_scope(&node) => {
                        if let Some(call) = ast::CallExpr::cast(node)
                            && dynamic_gradient(lints.source, &call)
                        {
                            lints.emit("hot_list_dynamic_gradient", call.syntax(), "this repeated gradient requires a dynamic gradient slot per live item");
                        }
                    }
                    _ => {}
                }
            }
        }
        if lints.diagnostics.len() > diag_before
            && let Some(flag) = pkg_had_diagnostics.get_mut(linked.package)
        {
            *flag = true;
        }
    }
    for (pkg, fp) in fingerprints.into_iter().enumerate() {
        if let Some(fp) = fp
            && !cached_clean[pkg]
            && !pkg_had_diagnostics[pkg]
        {
            cache.record_verified_library(fp, crate::cache::VerifiedLibrary { clean: true });
        }
    }
}
