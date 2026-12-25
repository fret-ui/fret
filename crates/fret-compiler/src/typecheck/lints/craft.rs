//! Source checks for local component, layout, and paint conventions.

mod accessibility;
pub(super) mod guards;
mod ratchets;
mod states;
pub(super) use states::{check_composition, referenced_skins};

use std::collections::BTreeSet;

use fret_loader::{
    TY_STRING_ID,
    schema::{BuiltinProp, CAP_COMPOSITE, CAP_PAINT},
};

use crate::{
    LintLevel,
    typecheck::types::{Substitution, Types, base},
};

use super::{
    AstNode, BuiltinDirective, Controller, Expr, K, Lints, Source, SyntaxNode, ast, dot, is_true,
    key, literal, name,
    sizing::{Axis, LayoutProps, inline_property},
    skins, ungroup,
};
use guards::{CHECKED, CONTRAST, DISABLED, Guard, HOVER, PRESSED, RTL, SELECTED};

fn constant_loop_key(expr: &Expr) -> bool {
    let Some(expr) = ungroup(expr.clone()) else {
        return false;
    };
    if dot(&expr).is_some() {
        return true;
    }
    if let Some(token) = literal(&expr) {
        return matches!(token.kind(), K::String | K::Raw | K::NumCandidate)
            || matches!(token.text(), "true" | "false" | "null");
    }
    if let Expr::Prefix(prefix) = expr
        && prefix
            .operator()
            .is_some_and(|op| matches!(op.kind(), K::Minus | K::Bang))
        && let Some(operand) = prefix.operand()
    {
        return constant_loop_key(&operand);
    }
    false
}

fn singleton_iterable(
    expr: Option<Expr>,
    locals: &std::collections::BTreeMap<String, Expr>,
) -> bool {
    fn check(expr: Expr, locals: &std::collections::BTreeMap<String, Expr>, depth: usize) -> bool {
        if depth >= 8 {
            return false;
        }
        let Some(expr) = ungroup(expr) else {
            return false;
        };
        match expr {
            Expr::List(list) => list.elements().count() <= 1,
            Expr::Ternary(ternary) => {
                let mut operands = ternary.operands();
                operands.next().is_some()
                    && operands
                        .next()
                        .is_some_and(|yes| check(yes, locals, depth + 1))
                    && operands
                        .next()
                        .is_some_and(|no| check(no, locals, depth + 1))
            }
            Expr::Match(choice) => {
                let mut arms = choice.arms().peekable();
                arms.peek().is_some()
                    && arms.all(|arm| arm.value().is_some_and(|v| check(v, locals, depth + 1)))
            }
            Expr::Name(ident) => ident
                .name()
                .and_then(|ident| locals.get(&name(ident)))
                .cloned()
                .is_some_and(|init| check(init, locals, depth + 1)),
            _ => false,
        }
    }

    expr.is_some_and(|expr| check(expr, locals, 0))
}

fn skin_covers_property(items: &[skins::Item<'_>], property: &str) -> bool {
    if items.is_empty() || items.iter().any(|item| item.syntax.is_none()) {
        return false;
    }
    let guards: Vec<_> = skin_rules(items)
        .into_iter()
        .filter(|rule| rule.key == property)
        .map(|rule| rule.guard)
        .collect();
    Guard::default().is_covered_by(&guards)
}

fn logical_length(property: &str) -> bool {
    use BuiltinProp::*;
    matches!(
        BuiltinProp::from_name(property),
        Some(
            W | H
                | Size
                | Len
                | Min
                | Max
                | Pad
                | Padding
                | PadX
                | PadY
                | PadStart
                | PadEnd
                | PadTop
                | PadBottom
                | Gap
                | GapX
                | GapY
                | RowGap
                | ColumnGap
                | Margin
                | MarginX
                | MarginY
                | MarginStart
                | MarginEnd
                | MarginTop
                | MarginBottom
                | Inset
                | InsetStart
                | InsetEnd
                | InsetTop
                | InsetBottom
                | Radius
                | RadiusTopStart
                | RadiusTopEnd
                | RadiusBottomStart
                | RadiusBottomEnd
                | FitTolerance
                | Cols
                | Rows
                | OffsetX
                | OffsetY
        )
    ) || matches!(
        property,
        "min_w" | "min_h" | "max_w" | "max_h" | "row_extent" | "col_extent" | "extent"
    )
}

fn negative_one(value: &Expr) -> bool {
    let Some(Expr::Prefix(prefix)) = ungroup(value.clone()) else {
        return false;
    };
    prefix.operator().is_some_and(|op| op.kind() == K::Minus)
        && prefix
            .operand()
            .as_ref()
            .and_then(literal)
            .and_then(|token| token.text().parse::<f64>().ok())
            == Some(1.0)
}

fn record_fields(value: &Expr) -> impl Iterator<Item = (String, Expr)> {
    let record = match ungroup(value.clone()) {
        Some(Expr::Record(record)) => Some(record),
        _ => None,
    };
    record.into_iter().flat_map(|record| {
        record
            .items()
            .filter_map(|item| {
                let ast::RecordEntry::Field(field) = item else {
                    return None;
                };
                Some((key(field.key())?, field.value()?))
            })
            .collect::<Vec<_>>()
    })
}

fn border_shorthand(key: &str) -> bool {
    matches!(
        key,
        "border" | "border_start" | "border_end" | "border_top" | "border_bottom"
    )
}

fn edge_mask(edge: &str) -> u8 {
    // One nibble per direction. A logical edge overlaps a physical edge
    // only in the direction in which they address the same side.
    const LEFT: u8 = 1;
    const RIGHT: u8 = 2;
    const TOP: u8 = 4;
    const BOTTOM: u8 = 8;
    let both = |edge| edge | (edge << 4);
    match edge {
        "x" => both(LEFT | RIGHT),
        "y" => both(TOP | BOTTOM),
        "start" => LEFT | (RIGHT << 4),
        "end" => RIGHT | (LEFT << 4),
        "left" => both(LEFT),
        "right" => both(RIGHT),
        "top" => both(TOP),
        "bottom" => both(BOTTOM),
        _ => u8::MAX,
    }
}

#[derive(PartialEq, Eq)]
enum Paint {
    Property(String),
    BorderColor(u8),
}

impl Paint {
    fn property(key: &str) -> Self {
        let color = match key {
            "border_color" => Some(""),
            _ => key
                .strip_suffix("_color")
                .and_then(|key| key.strip_prefix("border_")),
        };
        if let Some(edge) = color {
            return Self::BorderColor(edge_mask(edge));
        }
        Self::Property(key.to_owned())
    }

    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::BorderColor(left), Self::BorderColor(right)) => left & right != 0,
            _ => self == other,
        }
    }
}

struct Rule {
    module: usize,
    site: SyntaxNode,
    key: String,
    value: Expr,
    guard: Guard,
    scope: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TransitionDuration {
    Zero,
    Positive,
    Unknown,
}

impl TransitionDuration {
    pub(super) fn maybe_nonzero(self) -> bool {
        !matches!(self, Self::Zero)
    }
}

pub(super) struct BgTransition {
    pub(super) module: usize,
    pub(super) site: SyntaxNode,
    pub(super) guard: Guard,
    pub(super) duration: TransitionDuration,
}

pub(super) struct ValueBranch {
    pub(super) guard: Guard,
    pub(super) value: String,
}

#[derive(Default)]
pub(super) struct ColorStack {
    pub(super) bg: Vec<ValueBranch>,
    pub(super) color: Vec<ValueBranch>,
    pub(super) transitions: Vec<BgTransition>,
}

impl Rule {
    fn paint(&self) -> Vec<(Paint, Expr)> {
        let caps = super::property_caps(&self.key, Some(&self.value));
        if caps & (CAP_PAINT | CAP_COMPOSITE) == 0 && self.key != "color" {
            return Vec::new();
        }
        if border_shorthand(&self.key) {
            return record_fields(&self.value)
                .filter_map(|(field, value)| {
                    let target = match field.as_str() {
                        "color" => Paint::property(&format!("{}_color", self.key)),
                        "style" => Paint::property("border_style"),
                        _ => return None,
                    };
                    Some((target, value))
                })
                .collect();
        }
        vec![(Paint::property(&self.key), self.value.clone())]
    }

    fn disabled_dash(&self) -> bool {
        self.guard.requires(DISABLED)
            && !self.guard.requires(CONTRAST)
            && (self.key == "border_style" && dot(&self.value).as_deref() == Some("dashed")
                || border_shorthand(&self.key)
                    && record_fields(&self.value).any(|(key, value)| {
                        key == "style" && dot(&value).as_deref() == Some("dashed")
                    }))
    }

    fn icon_flip(&self) -> bool {
        self.guard.requires(RTL)
            && (self.key == "scale_x" && negative_one(&self.value)
                || self.key == "transform"
                    && record_fields(&self.value)
                        .any(|(key, value)| key == "scale_x" && negative_one(&value)))
    }

    fn selection(&self) -> bool {
        self.guard.requires(SELECTED | CHECKED) && !self.guard.requires(HOVER)
    }
}

fn rules(
    module: usize,
    entries: impl Iterator<Item = SyntaxNode>,
    bindings: &skins::Bindings,
    scope: usize,
) -> Vec<Rule> {
    let mut rules = Vec::new();
    guards::properties(
        entries,
        &Guard::default(),
        bindings,
        scope,
        &mut |property, guard| {
            if let (Some(key), Some(value)) = (key(property.key()), property.value()) {
                rules.push(Rule {
                    module,
                    site: property.syntax().clone(),
                    key,
                    value,
                    guard: guard.clone(),
                    scope,
                });
            }
        },
    );
    rules
}

fn classify_ms(
    source: Source<'_>,
    expr: &Expr,
    bindings: &skins::Bindings,
    depth: usize,
) -> TransitionDuration {
    if depth >= 8 {
        return TransitionDuration::Unknown;
    }
    if let Some(ms) = super::milliseconds(source, expr) {
        return if ms > 0.0 {
            TransitionDuration::Positive
        } else {
            TransitionDuration::Zero
        };
    }
    match ungroup(expr.clone()) {
        Some(Expr::Ternary(ternary)) => {
            let mut operands = ternary.operands();
            let Some(cond) = operands.next() else {
                return TransitionDuration::Unknown;
            };
            let (Some(yes), Some(no)) = (operands.next(), operands.next()) else {
                return TransitionDuration::Unknown;
            };
            if let Some(known) = bindings.guard(cond, &|_| None) {
                return classify_ms(source, if known { &yes } else { &no }, bindings, depth + 1);
            }
            match (
                classify_ms(source, &yes, bindings, depth + 1),
                classify_ms(source, &no, bindings, depth + 1),
            ) {
                (TransitionDuration::Zero, TransitionDuration::Zero) => TransitionDuration::Zero,
                (TransitionDuration::Positive, TransitionDuration::Positive) => {
                    TransitionDuration::Positive
                }
                _ => TransitionDuration::Unknown,
            }
        }
        Some(Expr::Match(choice)) => {
            let mut branches = bindings.match_branches(&choice).peekable();
            if branches.peek().is_none() {
                return TransitionDuration::Unknown;
            }
            let mut all_zero = true;
            let mut all_positive = true;
            for branch in branches {
                match classify_ms(source, &branch, bindings, depth + 1) {
                    TransitionDuration::Zero => all_positive = false,
                    TransitionDuration::Positive => all_zero = false,
                    TransitionDuration::Unknown => {
                        all_zero = false;
                        all_positive = false;
                    }
                }
            }
            if all_zero {
                TransitionDuration::Zero
            } else if all_positive {
                TransitionDuration::Positive
            } else {
                TransitionDuration::Unknown
            }
        }
        _ => TransitionDuration::Unknown,
    }
}

fn parse_bg_transition(
    source: Source<'_>,
    directive: &ast::DirectiveAttachment,
    guard: &Guard,
    bindings: &skins::Bindings,
) -> Option<BgTransition> {
    if directive.builtin() != Some(BuiltinDirective::Transition) {
        return None;
    }
    let prop = super::named_argument(directive, "prop")
        .as_ref()
        .and_then(dot);
    if prop.as_deref() != Some("bg") {
        return None;
    }
    let dur = super::named_argument(directive, "duration")
        .map_or(TransitionDuration::Unknown, |expr| {
            classify_ms(source, &expr, bindings, 0)
        });
    let delay = super::named_argument(directive, "delay")
        .map_or(TransitionDuration::Zero, |expr| {
            classify_ms(source, &expr, bindings, 0)
        });
    let duration = match (dur, delay) {
        (TransitionDuration::Positive, _) | (_, TransitionDuration::Positive) => {
            TransitionDuration::Positive
        }
        (TransitionDuration::Zero, TransitionDuration::Zero) => TransitionDuration::Zero,
        _ => TransitionDuration::Unknown,
    };
    Some(BgTransition {
        module: source.module,
        site: directive.syntax().clone(),
        guard: guard.clone(),
        duration,
    })
}

fn canonical_value(expr: &Expr, bindings: &skins::Bindings) -> String {
    if let Some(Expr::Name(ident)) = ungroup(expr.clone())
        && let Some(ident) = ident.name()
    {
        let text = name(ident);
        if !text.contains("::") {
            if let Some(lit) = bindings.literal_text(&text) {
                return lit;
            }
            let (scope, target, neg) = bindings.resolve_alias(&text);
            if scope != bindings.scope_id() || target != text || neg {
                let prefix = if neg { "!" } else { "" };
                return format!("{prefix}@{scope}:{target}");
            }
        }
    }
    fn push_tokens(node: &SyntaxNode, out: &mut String) {
        use fret_syntax::SyntaxElement;
        for child in node.children_with_tokens() {
            match child {
                SyntaxElement::Node(child) => push_tokens(&child, out),
                SyntaxElement::Token(token) if !token.kind().is_trivia() => {
                    out.push_str(token.text());
                    out.push('\0');
                }
                SyntaxElement::Token(_) => {}
            }
        }
    }
    let mut out = String::new();
    push_tokens(expr.syntax(), &mut out);
    out
}

fn expand_value_branches(
    expr: &Expr,
    guard: Guard,
    bindings: &skins::Bindings,
    scope: usize,
    depth: usize,
    out: &mut Vec<ValueBranch>,
) {
    if guard.is_empty() {
        return;
    }
    if depth >= 8 {
        out.push(ValueBranch {
            guard,
            value: canonical_value(expr, bindings),
        });
        return;
    }
    match ungroup(expr.clone()) {
        Some(Expr::Ternary(ternary)) => {
            let mut operands = ternary.operands();
            let (Some(cond), Some(yes), Some(no)) =
                (operands.next(), operands.next(), operands.next())
            else {
                out.push(ValueBranch {
                    guard,
                    value: canonical_value(expr, bindings),
                });
                return;
            };
            if let Some(known) = bindings.guard(cond.clone(), &|_| None) {
                expand_value_branches(
                    if known { &yes } else { &no },
                    guard,
                    bindings,
                    scope,
                    depth + 1,
                    out,
                );
                return;
            }
            let (g_yes, g_no) =
                guards::branch_guards(&cond, bindings, scope, ternary.syntax().range().start);
            match (guard.and(&g_yes), guard.and(&g_no)) {
                (Some(yes_guard), Some(no_guard)) => {
                    expand_value_branches(&yes, yes_guard, bindings, scope, depth + 1, out);
                    expand_value_branches(&no, no_guard, bindings, scope, depth + 1, out);
                }
                _ => out.push(ValueBranch {
                    guard,
                    value: canonical_value(expr, bindings),
                }),
            }
        }
        Some(Expr::Match(choice)) => {
            let static_branches: Vec<_> = bindings.match_branches(&choice).collect();
            if static_branches.len() == 1 && choice.arms().count() > 1 {
                if let Some(only) = static_branches.first() {
                    expand_value_branches(only, guard, bindings, scope, depth + 1, out);
                }
                return;
            }
            let arms = guards::match_arm_guards(&choice, &guard, bindings, scope);
            if arms.is_empty() {
                out.push(ValueBranch {
                    guard,
                    value: canonical_value(expr, bindings),
                });
                return;
            }
            for (arm_guard, arm_value) in arms {
                expand_value_branches(&arm_value, arm_guard, bindings, scope, depth + 1, out);
            }
        }
        _ => out.push(ValueBranch {
            guard,
            value: canonical_value(expr, bindings),
        }),
    }
}

pub(super) fn collect_entries_color_stack(
    source: Source<'_>,
    entries: impl Iterator<Item = SyntaxNode>,
    base_guard: &Guard,
    bindings: &skins::Bindings,
    scope: usize,
    stack: &mut ColorStack,
) {
    guards::traverse(entries, base_guard, bindings, scope, &mut |entry, guard| {
        if let Some(property) = ast::Property::cast(entry.clone())
            && let (Some(prop), Some(value)) = (key(property.key()), property.value())
        {
            match prop.as_str() {
                "bg" => {
                    expand_value_branches(&value, guard.clone(), bindings, scope, 0, &mut stack.bg)
                }
                "color" => {
                    expand_value_branches(
                        &value,
                        guard.clone(),
                        bindings,
                        scope,
                        0,
                        &mut stack.color,
                    );
                }
                _ => {}
            }
            return;
        }
        let directive = ast::DirectiveAttachment::cast(entry.clone())
            .or_else(|| ast::Directive::cast(entry).and_then(|item| item.attachment()));
        if let Some(directive) = directive
            && let Some(transition) = parse_bg_transition(source, &directive, guard, bindings)
        {
            stack.transitions.push(transition);
        }
    });
}

pub(super) fn skin_color_stack(
    items: &[skins::Item<'_>],
    base_guard: &Guard,
    stack: &mut ColorStack,
) {
    for item in items {
        let scope = item.bindings.scope_id();
        collect_entries_color_stack(
            item.source,
            item.syntax.clone().into_iter(),
            base_guard,
            &item.bindings,
            scope,
            stack,
        );
    }
}

fn guarded_skin_variants<'a>(
    source: Source<'a>,
    expr: Expr,
    guard: Guard,
    next_scope: &mut usize,
    depth: usize,
) -> Option<Vec<(Guard, Vec<skins::Item<'a>>)>> {
    if guard.is_empty() {
        return Some(Vec::new());
    }
    if depth >= 16 {
        return None;
    }
    let root_bindings = skins::Bindings::default();
    match ungroup(expr.clone())? {
        Expr::Ternary(ternary) => {
            let mut operands = ternary.operands();
            let (cond, yes, no) = (operands.next()?, operands.next()?, operands.next()?);
            if let Some(known) = root_bindings.guard(cond.clone(), &|_| None) {
                return guarded_skin_variants(
                    source,
                    if known { yes } else { no },
                    guard,
                    next_scope,
                    depth + 1,
                );
            }
            let (g_yes, g_no) =
                guards::branch_guards(&cond, &root_bindings, 0, ternary.syntax().range().start);
            let mut out = Vec::new();
            if let Some(gy) = guard.and(&g_yes) {
                out.extend(guarded_skin_variants(
                    source,
                    yes,
                    gy,
                    next_scope,
                    depth + 1,
                )?);
            }
            if let Some(gn) = guard.and(&g_no) {
                out.extend(guarded_skin_variants(
                    source,
                    no,
                    gn,
                    next_scope,
                    depth + 1,
                )?);
            }
            (out.len() <= 64).then_some(out)
        }
        Expr::Match(choice) => {
            let mut out = Vec::new();
            for (arm_guard, arm_value) in
                guards::match_arm_guards(&choice, &guard, &root_bindings, 0)
            {
                out.extend(guarded_skin_variants(
                    source,
                    arm_value,
                    arm_guard,
                    next_scope,
                    depth + 1,
                )?);
                if out.len() > 64 {
                    return None;
                }
            }
            Some(out)
        }
        Expr::List(list) => {
            let mut acc: Vec<(Guard, Vec<skins::Item<'a>>)> = vec![(guard, Vec::new())];
            for entry in list.items() {
                let ast::ListItem::Value(value) = entry else {
                    return None;
                };
                let choices =
                    guarded_skin_variants(source, value, Guard::default(), next_scope, depth + 1)?;
                let mut next = Vec::new();
                for (g1, items1) in &acc {
                    for (g2, items2) in &choices {
                        let combined = g1.and(g2)?;
                        if combined.is_empty() {
                            continue;
                        }
                        if next.len() >= 64 {
                            return None;
                        }
                        let mut merged = items1.clone();
                        merged.extend(items2.iter().cloned());
                        next.push((combined, merged));
                    }
                }
                acc = next;
            }
            Some(acc)
        }
        Expr::Binary(binary) if binary.operator()?.kind() == K::Coalesce => {
            let mut operands = binary.operands();
            let (left, right) = (operands.next()?, operands.next()?);
            let mut choices =
                guarded_skin_variants(source, left, guard.clone(), next_scope, depth + 1)?;
            if choices.iter().any(|(_, items)| items.is_empty()) {
                choices.extend(guarded_skin_variants(
                    source,
                    right,
                    guard,
                    next_scope,
                    depth + 1,
                )?);
            }
            (choices.len() <= 64).then_some(choices)
        }
        _ => {
            let items = skins::variants_with_scope(source, expr, next_scope);
            Some(
                items
                    .into_iter()
                    .map(|list| (guard.clone(), list))
                    .collect(),
            )
        }
    }
}

fn skin_rules(items: &[skins::Item<'_>]) -> Vec<Rule> {
    let mut result = Vec::new();
    for item in items {
        let scope = item.bindings.scope_id();
        result.extend(rules(
            item.source.module,
            item.syntax.clone().into_iter(),
            &item.bindings,
            scope,
        ));
    }
    result
}

fn layout_literals(node: &SyntaxNode, visit: &mut impl FnMut(ast::LiteralExpr)) {
    if let Some(literal) = ast::LiteralExpr::cast(node.clone()) {
        visit(literal);
    } else if let Some(ternary) = ast::TernaryExpr::cast(node.clone()) {
        for value in skins::Bindings::default().ternary_branches(&ternary) {
            layout_literals(value.syntax(), visit);
        }
    } else if let Some(choice) = ast::MatchExpr::cast(node.clone()) {
        for value in skins::Bindings::default().match_branches(&choice) {
            layout_literals(value.syntax(), visit);
        }
    } else {
        for child in node.children() {
            layout_literals(&child, visit);
        }
    }
}

fn scroll_ancestor(node: &SyntaxNode) -> Option<ast::Node> {
    std::iter::successors(node.parent(), |ancestor| ancestor.parent())
        .take_while(|ancestor| ancestor.kind() != K::ComponentBody)
        .cloned()
        .filter_map(ast::Node::cast)
        .find(|ancestor| {
            ancestor
                .name()
                .is_some_and(|tag| name(tag) == "scroll_view")
        })
}

fn is_virtual_list_contract(source: Source<'_>, component: &ast::Component) -> bool {
    let pkg_name = source
        .program
        .modules
        .get(source.module)
        .and_then(|module| source.program.packages.get(module.package))
        .map(|pkg| pkg.manifest.name.as_str());
    if pkg_name == Some("@fret_ui/app")
        && crate::typecheck::decl_name(component.syntax()) == "VirtualList"
    {
        return true;
    }
    let Some(body) = component.body() else {
        return false;
    };
    body.syntax()
        .descendants()
        .filter_map(ast::ForNode::cast)
        .any(|for_node| {
            for_node
                .source()
                .and_then(|src| src.virtualization())
                .is_some()
                && for_node.body().is_some_and(|loop_body| {
                    loop_body
                        .syntax()
                        .descendants()
                        .filter_map(ast::Slot::cast)
                        .any(|slot| super::slot_name(slot.syntax()) == "item")
                })
        })
}

fn fixed_extent(value: &Expr, accepts_number: bool) -> bool {
    literal(value).is_some_and(|token| {
        token.kind() == K::NumCandidate
            && (token.text().ends_with("dp")
                || token.text().ends_with("px")
                || accepts_number && token.text().replace('_', "").parse::<f64>().is_ok())
    })
}

fn popup_controller(controller: Option<Controller>) -> bool {
    matches!(
        controller,
        Some(
            Controller::Overlay
                | Controller::EdgeOverlay
                | Controller::Menu
                | Controller::Select
                | Controller::Combobox
                | Controller::Autocomplete
                | Controller::CommandPalette
                | Controller::Listbox
        )
    )
}

fn popup_content(source: Source<'_>, node: &ast::Node) -> bool {
    if matches!(
        super::explicit_role(node).as_deref(),
        Some("listbox" | "menu")
    ) {
        return true;
    }
    let content = |key: Option<String>| matches!(key.as_deref(), Some("popup" | "content"));
    let part = node.parts().any(|part| content(key(part.name())));
    let mut fill = false;
    for ancestor in std::iter::successors(node.syntax().parent(), |item| item.parent()) {
        if let Some(slot) = ast::FillSlot::cast(ancestor.clone()) {
            fill = content(key(slot.name()));
        } else if let Some(parent) = ast::Node::cast(ancestor.clone()) {
            let tag = parent.name().map(name).unwrap_or_default();
            let target = popup_controller(Controller::for_tag(&tag))
                || super::component_call(source, &parent).is_some_and(|(_, component)| {
                    popup_controller(super::native_controller(&component))
                });
            if fill {
                return target
                    || tag.ends_with("Popup")
                    || tag.ends_with("Overlay")
                    || matches!(tag.as_str(), "popup" | "overlay");
            }
            if !part || target {
                return part && target;
            }
        } else if let Some(component) = ast::Component::cast(ancestor.clone()) {
            return part && popup_controller(super::native_controller(&component));
        }
    }
    false
}

fn is_popup(node: &ast::Node) -> bool {
    super::has_directive(node, fret_syntax::BuiltinDirective::AnchorTo)
        || matches!(
            node.name().map(name).as_deref(),
            Some("popup" | "popover" | "dialog" | "Popup" | "Popover" | "Dialog")
        )
        || inline_property(node, &["role", "a11y_role", "layer"])
            .and_then(|value| dot(&value))
            .is_some_and(|role| {
                matches!(
                    role.as_str(),
                    "dialog" | "alertdialog" | "popover" | "popup"
                )
            })
}

fn fixed_minimum(source: Source<'_>, width: &Expr) -> bool {
    let Some(Expr::Call(call)) = ungroup(width.clone()) else {
        return false;
    };
    // CSS clamp gives the minimum priority even over a smaller viewport maximum.
    call.name().map(name).as_deref() == Some("clamp")
        && call
            .arguments()
            .next()
            .and_then(|arg| arg.value())
            .is_some_and(|min| {
                super::measure(source, &min)
                    .is_some_and(|(n, unit)| n > 0.0 && matches!(unit, "dp" | "px" | "rem"))
            })
}

impl Lints<'_, '_> {
    pub(super) fn semantic_props(&mut self, component: &ast::Component) {
        // Wrapped controllers can publish their declared ports without an authored emit.
        if component.wraps().is_none()
            && self
                .manifest
                .lints
                .effective_level("unemitted_component_event")
                != Some(LintLevel::Allow)
        {
            let emitted: BTreeSet<_> = component
                .syntax()
                .descendants()
                .filter_map(ast::EmitOp::cast)
                .filter_map(|op| op.action().map(name))
                .map(|action| action.strip_prefix("self::").unwrap_or(&action).to_owned())
                .collect();
            for event in component
                .items()
                .filter_map(|item| ast::Event::cast(item.syntax().clone()))
            {
                let event_name = crate::typecheck::decl_name(event.syntax());
                if !emitted.contains(&event_name) {
                    self.emit(
                        "unemitted_component_event",
                        event.syntax(),
                        format!("`{event_name}` is never emitted by this component"),
                    );
                }
            }
        }
        self.semantic_choices(
            component,
            component.type_params(),
            component
                .parameters()
                .iter()
                .flat_map(ast::CompParams::parameters)
                .filter_map(|param| {
                    Some((
                        name(param.name()?),
                        param.type_expr()?,
                        param.syntax().clone(),
                    ))
                }),
        );
    }

    pub(super) fn semantic_choices(
        &mut self,
        declaration: &impl AstNode,
        parameters: Option<ast::TypeParams>,
        choices: impl Iterator<Item = (String, ast::TypeExpr, SyntaxNode)>,
    ) {
        const RULE: &str = "string_semantic_prop";
        if !self.enabled(RULE)
            || declaration
                .visibility()
                .is_none_or(|visibility| visibility.is_package())
        {
            return;
        }
        let mut types = Types::default();
        let mut subst = Substitution::new();
        let Source { program, module } = self.source;
        for (position, name) in parameters
            .iter()
            .flat_map(ast::TypeParams::names)
            .enumerate()
        {
            if let Ok(ty) = types.schema_parameter(
                module,
                declaration.syntax().range().start,
                name.text(),
                position,
            ) {
                subst.insert(name.text().to_owned(), ty);
            }
        }
        for (prop, ty, site) in choices {
            if matches!(
                prop.as_str(),
                "variant"
                    | "tone"
                    | "size"
                    | "severity"
                    | "intent"
                    | "placement"
                    | "orientation"
                    | "activation"
                    | "kind"
                    | "side"
                    | "presentation"
                    | "pattern"
                    | "appearance"
            ) && types
                .resolve(program, module, &ty, &subst)
                .is_ok_and(|ty| base(ty) == TY_STRING_ID)
            {
                self.emit(
                    RULE,
                    &site,
                    format!("type the public `{prop}` choice with an `export enum`"),
                );
            }
        }
    }

    pub(super) fn craft(&mut self, node: &SyntaxNode) {
        if let Some(property) = ast::Property::cast(node.clone()) {
            if let (Some(property), Some(value)) = (key(property.key()), property.value()) {
                self.craft_property(&property, value);
            }
        } else if let Some(actual) = ast::Actual::cast(node.clone()) {
            if let (Some(property), Some(value)) = (key(actual.key()), super::actual_value(&actual))
            {
                self.craft_property(&property, value);
            }
        } else if let Some(directive) = ast::DirectiveAttachment::cast(node.clone()) {
            self.virtual_extent(&directive);
            let lengths: &[&str] = match directive.builtin() {
                Some(fret_syntax::BuiltinDirective::AnchorTo) => &["gap", "cross_offset", "margin"],
                Some(fret_syntax::BuiltinDirective::Virtual) => {
                    &["extent", "row_extent", "col_extent"]
                }
                _ => &[],
            };
            for property in lengths {
                if let Some(value) = super::named_argument(&directive, property) {
                    self.large_px(property, &value);
                }
                for option in directive
                    .payload()
                    .iter()
                    .flat_map(ast::DirectivePayload::virtual_options)
                {
                    if key(option.key()).as_deref() == Some(*property)
                        && let Some(value) = option.value()
                    {
                        self.large_px(property, &value);
                    }
                }
            }
        } else if let Some(node) = ast::Node::cast(node.clone()) {
            self.craft_node(&node);
        } else if matches!(node.kind(), K::SkinBody | K::SkinLeafBody | K::ModPartBody) {
            let rules = rules(
                self.source.module,
                node.children(),
                &skins::Bindings::default(),
                0,
            );
            self.dashed_borders(&rules);
            self.hover_rules(&rules, &[], &mut BTreeSet::new());
            if self.check_composition && node.kind() != K::SkinBody {
                let mut stack = ColorStack::default();
                collect_entries_color_stack(
                    self.source,
                    node.children(),
                    &Guard::default(),
                    &skins::Bindings::default(),
                    0,
                    &mut stack,
                );
                self.composed_states(node, Some(&rules), &[]);
                self.check_desynced_bg_color(node, stack, ColorStack::default(), true);
            }
        }
    }

    fn virtual_extent(&mut self, directive: &ast::DirectiveAttachment) {
        if directive.builtin() != Some(fret_syntax::BuiltinDirective::Virtual) {
            return;
        }
        for option in directive
            .payload()
            .iter()
            .flat_map(ast::DirectivePayload::virtual_options)
        {
            let Some(property) = key(option.key()) else {
                continue;
            };
            if matches!(property.as_str(), "extent" | "row_extent")
                && let Some(value) = option.value().filter(|value| fixed_extent(value, false))
                && (property == "row_extent"
                    || scroll_ancestor(directive.syntax()).is_none_or(|scroll| {
                        !matches!(
                            inline_property(&scroll, &["axis"])
                                .as_ref()
                                .and_then(dot)
                                .as_deref(),
                            Some("x" | "row")
                        )
                    }))
            {
                self.emit(
                    "fixed_virtual_row_extent",
                    value.syntax(),
                    "use a text-scale-aware virtual row extent",
                );
            }
        }
    }

    pub(super) fn component_keys(&mut self, body: &SyntaxNode) {
        let mut locals = std::collections::BTreeMap::new();
        for child in body.children() {
            if let Some(binding) = ast::Let::cast(child)
                && let Some(binder) = binding.pattern().and_then(|p| p.binder())
                && let Some(value) = binding.expression()
            {
                locals.insert(binder.syntax().text().trim().to_owned(), value);
            }
        }
        self.key_block(
            body,
            &locals,
            &mut BTreeSet::new(),
            &mut std::collections::BTreeMap::new(),
            &Guard::default(),
        );
    }

    fn key_block(
        &mut self,
        body: &SyntaxNode,
        locals: &std::collections::BTreeMap<String, Expr>,
        ancestors: &mut BTreeSet<String>,
        siblings: &mut std::collections::BTreeMap<String, Vec<Guard>>,
        active: &Guard,
    ) {
        if active.is_empty() {
            return;
        }
        if let Some(if_node) = ast::IfNode::cast(body.clone()) {
            let bindings = skins::Bindings::default();
            let cond_expr = if_node.condition().and_then(|c| c.expression());
            let then_cond = cond_expr
                .as_ref()
                .and_then(|expr| Guard::from_condition(expr.clone(), &bindings, 0, false));
            let else_cond = cond_expr
                .as_ref()
                .and_then(|expr| Guard::from_condition(expr.clone(), &bindings, 0, true));
            let (then_guard, else_guard) = match (then_cond, else_cond) {
                (Some(yes), Some(no)) => (
                    active.and(&yes).unwrap_or_else(|| active.clone()),
                    active.and(&no).unwrap_or_else(|| active.clone()),
                ),
                _ => {
                    let tag = format!("__if_{}", body.range().start);
                    (
                        active
                            .and(&Guard::equal(0, tag.clone(), "then".into()))
                            .unwrap_or_else(|| active.clone()),
                        active
                            .and(&Guard::equal(0, tag, "else".into()))
                            .unwrap_or_else(|| active.clone()),
                    )
                }
            };
            if let Some(then_body) = if_node.then_body() {
                self.key_block(then_body.syntax(), locals, ancestors, siblings, &then_guard);
            }
            if let Some(else_branch) = if_node.else_branch() {
                if let Some(nested) = else_branch.if_node() {
                    self.key_block(nested.syntax(), locals, ancestors, siblings, &else_guard);
                } else if let Some(else_body) = else_branch.body() {
                    self.key_block(else_body.syntax(), locals, ancestors, siblings, &else_guard);
                }
            }
            return;
        }
        if let Some(match_node) = ast::MatchNode::cast(body.clone()) {
            let tag = format!("__match_{}", body.range().start);
            for (index, arm) in match_node.arms().enumerate() {
                let arm_guard = active
                    .and(&Guard::equal(0, tag.clone(), index.to_string()))
                    .unwrap_or_else(|| active.clone());
                if let Some(arm_body) = arm.body() {
                    self.key_block(arm_body.syntax(), locals, ancestors, siblings, &arm_guard);
                }
            }
            return;
        }
        for child in body.children() {
            if let Some(node) = ast::Node::cast(child.clone()) {
                let value = inline_property(&node, &["key"]).and_then(|value| {
                    let token = literal(&value)
                        .filter(|token| matches!(token.kind(), K::String | K::Raw))?;
                    Some((value, fret_syntax::decode_string_literal(token.text())?))
                });
                let mut added = None;
                if let Some((value, key)) = value {
                    let entries = siblings.entry(key.clone()).or_default();
                    let duplicate = entries.iter().any(|existing| existing.overlaps(active));
                    entries.push(active.clone());
                    if ancestors.contains(&key) || duplicate {
                        self.emit(
                            "duplicate_or_shadowed_key",
                            value.syntax(),
                            format!("literal key {key:?} also identifies a sibling or ancestor"),
                        );
                    }
                    if ancestors.insert(key.clone()) {
                        added = Some(key);
                    }
                }
                if let Some(body) = node.body() {
                    self.key_block(
                        body.syntax(),
                        locals,
                        ancestors,
                        &mut std::collections::BTreeMap::new(),
                        &Guard::default(),
                    );
                }
                if let Some(key) = added {
                    ancestors.remove(&key);
                }
            } else if matches!(child.kind(), K::IfNode | K::MatchNode) {
                self.key_block(&child, locals, ancestors, siblings, active);
            } else if let Some(for_node) = ast::ForNode::cast(child.clone()) {
                self.list_loop(&for_node);
                if let Some(source) = for_node.source()
                    && source.virtualization().is_none()
                    && let Some(key_expr) = source.key_expression()
                {
                    if constant_loop_key(&key_expr)
                        && !singleton_iterable(source.iterable(), locals)
                    {
                        self.emit(
                            "duplicate_or_shadowed_key",
                            key_expr.syntax(),
                            "constant loop key collides across iterations",
                        );
                    } else if super::loop_keys::loses_identity(self.source, &for_node, &key_expr) {
                        self.emit(
                            "duplicate_or_shadowed_key",
                            key_expr.syntax(),
                            "formatting a RowKey can reuse another row's local state. Key the loop on the raw RowKey and use a nested key for the edit session",
                        );
                    }
                }
                if let Some(body) = for_node.body() {
                    self.key_block(body.syntax(), locals, ancestors, siblings, active);
                }
            } else if matches!(child.kind(), K::Slot | K::FillSlot)
                && let Some(body) = ast::child::<ast::Body>(&child)
            {
                self.key_block(
                    body.syntax(),
                    locals,
                    ancestors,
                    &mut std::collections::BTreeMap::new(),
                    &Guard::default(),
                );
            }
        }
    }

    fn large_px(&mut self, property: &str, value: &Expr) {
        if self
            .manifest
            .lints
            .effective_level("large_px_layout_literal")
            == Some(LintLevel::Allow)
        {
            return;
        }
        layout_literals(value.syntax(), &mut |expr| {
            if expr.value().is_some_and(|token| {
                token.kind() == K::NumCandidate
                    && token
                        .text()
                        .strip_suffix("px")
                        .and_then(|value| value.replace('_', "").parse::<f64>().ok())
                        .is_some_and(|value| value > 2.0)
            }) {
                self.emit(
                    "large_px_layout_literal",
                    expr.syntax(),
                    format!("use dp, rem, or a layout token for `{property}`"),
                );
            }
        });
    }

    fn craft_property(&mut self, property: &str, value: Expr) {
        if logical_length(property) {
            self.large_px(property, &value);
        }
        if property == "aria_hidden" && is_true(Some(value.clone())) {
            self.emit(
                "deprecated_aria_hidden_prop",
                value.syntax(),
                "use a11y: .decorative for a statically decorative node",
            );
        }
    }

    fn popup_width(&mut self, node: &ast::Node) {
        let mut source = self.source;
        let mut props = LayoutProps::resolve(source, node, &LayoutProps::default());
        let Some((origin, width)) = props.resting_axis(Axis::Inline) else {
            return;
        };
        let fixed = super::measure(origin, &width)
            .is_some_and(|(_, unit)| matches!(unit, "dp" | "px" | "rem"));
        if !fixed && !fixed_minimum(origin, &width) {
            return;
        }
        let mut popup = is_popup(node);
        let mut content = popup_content(source, node);
        // Follow forwarded props only while this caller's width wins. A locked
        // width on the callee is checked at its own declaration.
        let mut current = node.clone();
        for _ in 0..64 {
            let Some((callee_source, callee)) = super::component_call(source, &current) else {
                break;
            };
            let Some(root) = super::component_root(&callee) else {
                break;
            };
            if !root
                .actuals()
                .is_some_and(|args| args.spreads().next().is_some())
            {
                break;
            }
            source = callee_source;
            current = root;
            props = LayoutProps::resolve(source, &current, &props);
            if !props
                .resting_axis(Axis::Inline)
                .is_some_and(|(owner, value)| owner.at(value.syntax()) == origin.at(width.syntax()))
            {
                return;
            }
            popup |= is_popup(&current);
            content |= popup_content(source, &current);
        }
        let fix = "bound the popup with w: clamp(0dp, preferred, 100vw)";
        let site = if origin.module == self.source.module {
            width.syntax()
        } else {
            node.syntax()
        };
        if popup && fixed {
            self.emit("unbounded_popup_width", site, fix);
        } else if popup || content {
            self.emit("unbounded_popup_content_width", site, fix);
        }
    }

    fn craft_node(&mut self, node: &ast::Node) {
        let tag = node.name().map(name);
        if self.enabled("unbounded_popup_width") || self.enabled("unbounded_popup_content_width") {
            self.popup_width(node);
        }
        self.live_region(node);
        self.implicit_icon_color(node);
        if tag.as_deref() == Some("tree_view")
            && let Some(value) =
                inline_property(node, &["row_height"]).filter(|value| fixed_extent(value, true))
        {
            self.emit(
                "fixed_virtual_row_extent",
                value.syntax(),
                "use a text-scale-aware tree row height",
            );
        }
        if let Some((callee_source, callee)) = super::component_call(self.source, node)
            && is_virtual_list_contract(callee_source, &callee)
        {
            let horizontal = inline_property(node, &["orientation"])
                .as_ref()
                .and_then(dot)
                .as_deref()
                == Some("Horizontal")
                || (inline_property(node, &["orientation"]).is_none()
                    && callee.body().is_some_and(|body| {
                        body.syntax()
                            .descendants()
                            .filter_map(ast::Node::cast)
                            .any(|n| {
                                n.name().map(name).as_deref() == Some("scroll_view")
                                    && matches!(
                                        inline_property(&n, &["axis"])
                                            .as_ref()
                                            .and_then(dot)
                                            .as_deref(),
                                        Some("x" | "row")
                                    )
                            })
                    }));
            if !horizontal
                && let Some(value) = inline_property(node, &["estimated_extent"])
                    .filter(|value| fixed_extent(value, false))
            {
                self.emit(
                    "fixed_virtual_row_extent",
                    value.syntax(),
                    "use a text-scale-aware virtual row extent",
                );
            }
            if !horizontal && let Some(body) = node.body() {
                for child in body.syntax().children() {
                    let Some(slot) = ast::FillSlot::cast(child) else {
                        continue;
                    };
                    if key(slot.name()).as_deref() != Some("item") {
                        continue;
                    }
                    let Some(fill_body) = ast::child::<ast::Body>(slot.syntax()) else {
                        continue;
                    };
                    self.check_virtual_list_item_nodes(fill_body.syntax());
                }
            }
        }
        if tag.as_deref() == Some("scroll_view")
            && scroll_ancestor(node.syntax()).is_some()
            && inline_property(node, &["overscroll"]).is_none()
            && !inline_property(node, &["skin"]).is_some_and(|skin| {
                skins::variants(self.source, skin)
                    .iter()
                    .all(|items| skin_covers_property(items, "overscroll"))
            })
        {
            self.emit(
                "nested_scroll_missing_overscroll",
                node.syntax(),
                "set overscroll explicitly on the nested scroll_view",
            );
        }
        if tag.as_deref() == Some("spacer")
            && let Some(first) = node.actuals().and_then(|args| args.arguments().next())
            && first.key().is_none()
            && let Some(value) = super::actual_value(&first)
        {
            self.large_px("len", &value);
        }

        let inline = rules(
            self.source.module,
            node.items().map(|item| item.syntax().clone()),
            &skins::Bindings::default(),
            0,
        );
        self.border_start_text_clearance(node, &inline);
        self.resize_handle_discoverability(node, &inline);
        self.dashed_borders(&inline);
        let icon = tag
            .as_deref()
            .and_then(|tag| tag.rsplit("::").next())
            .is_some_and(|tag| matches!(tag, "icon" | "Icon"));
        if icon {
            self.mirrored_icon_rotation(node);
        }
        let check_icon = icon && self.enabled("manual_rtl_scale_flip_on_icon");
        let check_hover = self.enabled("hover_overrides_selection_state")
            || self.enabled("pressed_shadowed_by_selection");
        let mut flips = false;
        if check_icon {
            for rule in inline.iter().filter(|rule| rule.icon_flip()) {
                self.emit(
                    "manual_rtl_scale_flip_on_icon",
                    &rule.site,
                    "use mirror_rtl: true on the icon",
                );
                flips = true;
            }
        }
        if !self.check_composition
            && !check_icon
            && (!check_hover
                || !inline
                    .iter()
                    .any(|rule| rule.guard.requires(HOVER | SELECTED | CHECKED))
                    && inline_property(node, &["skin"]).is_none())
        {
            return;
        }
        let skin = inline_property(node, &["skin"]);
        let variants = skin.clone().map_or_else(
            || vec![Vec::new()],
            |skin| skins::variants(self.source, skin),
        );
        let mut reported = BTreeSet::new();
        let is_decorative = super::decorative(node);
        let local = if self.check_composition {
            let mut local = Vec::new();
            local.extend(
                node.actuals()
                    .iter()
                    .flat_map(ast::Actuals::arguments)
                    .filter_map(|arg| {
                        let key = key(arg.key())?;
                        if !key.starts_with("border") {
                            return None;
                        }
                        Some(Rule {
                            module: self.source.module,
                            key,
                            site: arg.syntax().clone(),
                            value: super::actual_value(&arg)?,
                            guard: Guard::default(),
                            scope: 0,
                        })
                    }),
            );
            local.extend(inline);
            local
        } else {
            inline
        };
        for variant in variants {
            let attached = skin_rules(&variant);
            if check_hover {
                self.hover_rules(&local, &attached, &mut reported);
            }
            if self.check_composition && variant.iter().all(|item| item.syntax.is_some()) {
                let site = skin.as_ref().map_or(node.syntax(), AstNode::syntax);
                self.composed_states(site, skin.as_ref().map(|_| attached.as_slice()), &local);
            }
            if check_icon && !flips && attached.iter().any(Rule::icon_flip) {
                self.emit(
                    "manual_rtl_scale_flip_on_icon",
                    node.syntax(),
                    "the applied skin flips this icon in RTL; use mirror_rtl: true on the icon",
                );
                flips = true;
            }
        }
        if !is_decorative && self.enabled("desynced_bg_color_transition") {
            let root_bindings = skins::Bindings::default();
            let mut skin_stack = ColorStack::default();
            let mut opaque_skin = false;
            if let Some(skin_expr) = skin.clone() {
                let mut next_scope = 1;
                if let Some(guarded) = guarded_skin_variants(
                    self.source,
                    skin_expr,
                    Guard::default(),
                    &mut next_scope,
                    0,
                ) {
                    if guarded
                        .iter()
                        .all(|(_, items)| items.iter().all(|item| item.syntax.is_some()))
                    {
                        for (v_guard, items) in guarded {
                            skin_color_stack(&items, &v_guard, &mut skin_stack);
                        }
                    } else {
                        opaque_skin = true;
                    }
                } else {
                    opaque_skin = true;
                }
            }
            if !opaque_skin {
                let mut inline_stack = ColorStack::default();
                for arg in node.actuals().iter().flat_map(ast::Actuals::arguments) {
                    let Some(prop) = key(arg.key()) else {
                        continue;
                    };
                    if let Some(value) = super::actual_value(&arg) {
                        match prop.as_str() {
                            "bg" => expand_value_branches(
                                &value,
                                Guard::default(),
                                &root_bindings,
                                0,
                                0,
                                &mut inline_stack.bg,
                            ),
                            "color" => expand_value_branches(
                                &value,
                                Guard::default(),
                                &root_bindings,
                                0,
                                0,
                                &mut inline_stack.color,
                            ),
                            _ => {}
                        }
                    }
                }
                for directive in super::directives(node) {
                    if let Some(transition) = parse_bg_transition(
                        self.source,
                        &directive,
                        &Guard::default(),
                        &root_bindings,
                    ) {
                        inline_stack.transitions.push(transition);
                    }
                }
                collect_entries_color_stack(
                    self.source,
                    node.items().map(|item| item.syntax().clone()),
                    &Guard::default(),
                    &root_bindings,
                    0,
                    &mut inline_stack,
                );
                let site = skin.as_ref().map_or(node.syntax(), AstNode::syntax);
                self.check_desynced_bg_color(site, skin_stack, inline_stack, skin.is_some());
            }
        }
    }

    fn check_virtual_list_item_nodes(&mut self, body: &SyntaxNode) {
        if let Some(if_node) = ast::IfNode::cast(body.clone()) {
            if let Some(then_body) = if_node.then_body() {
                self.check_virtual_list_item_nodes(then_body.syntax());
            }
            if let Some(else_branch) = if_node.else_branch() {
                if let Some(nested) = else_branch.if_node() {
                    self.check_virtual_list_item_nodes(nested.syntax());
                } else if let Some(else_body) = else_branch.body() {
                    self.check_virtual_list_item_nodes(else_body.syntax());
                }
            }
            return;
        }
        if let Some(match_node) = ast::MatchNode::cast(body.clone()) {
            for arm in match_node.arms() {
                if let Some(arm_body) = arm.body() {
                    self.check_virtual_list_item_nodes(arm_body.syntax());
                }
            }
            return;
        }
        for child in body.children() {
            if matches!(child.kind(), K::IfNode | K::MatchNode) {
                self.check_virtual_list_item_nodes(&child);
            } else if let Some(item_child) = ast::Node::cast(child) {
                if super::decorative(&item_child)
                    || matches!(
                        item_child.name().map(name).as_deref(),
                        Some("spacer" | "divider")
                    )
                {
                    continue;
                }
                if let Some(value) =
                    inline_property(&item_child, &["h"]).filter(|value| fixed_extent(value, false))
                {
                    self.emit(
                        "fixed_virtual_row_extent",
                        value.syntax(),
                        "avoid locking row height to a fixed literal inside VirtualList; use .fit or clamp(..., .fit, .unbounded)",
                    );
                }
            }
        }
    }

    fn dashed_borders(&mut self, rules: &[Rule]) {
        for rule in rules.iter().filter(|rule| rule.disabled_dash()) {
            self.emit(
                "non_hc_disabled_dashed_border",
                &rule.site,
                "guard the disabled dashed border with `when .high_contrast`",
            );
        }
    }

    fn hover_rules(
        &mut self,
        rules: &[Rule],
        skin: &[Rule],
        reported: &mut BTreeSet<(&'static str, (u32, u32))>,
    ) {
        let ordered: Vec<_> = skin.iter().chain(rules).collect();
        for (i, rule) in ordered.iter().enumerate() {
            let hover = rule.guard.requires(HOVER);
            let selection = rule.selection() && !rule.guard.requires(PRESSED);
            if !hover && !selection {
                continue;
            }
            for earlier in ordered.iter().take(i) {
                if i < skin.len() && earlier.scope == rule.scope {
                    continue;
                }
                let hover_last = hover
                    && earlier.selection()
                    && earlier.guard.overridden_selection(&rule.guard).is_some();
                let selection_last = selection
                    && earlier.guard.requires(HOVER)
                    && !earlier.guard.requires(SELECTED | CHECKED | PRESSED);
                let code = if hover_last || selection_last {
                    "hover_overrides_selection_state"
                } else if selection && earlier.guard.requires(PRESSED) {
                    "pressed_shadowed_by_selection"
                } else {
                    continue;
                };
                let range = rule.site.range();
                let key = (code, (range.start, range.end));
                if reported.contains(&key) {
                    continue;
                }
                let Some(overlap) = earlier.guard.and(&rule.guard) else {
                    continue;
                };
                if overlap.is_empty() {
                    continue;
                }
                for (target, value) in rule.paint() {
                    for (previous, prior) in earlier.paint() {
                        if !previous.overlaps(&target)
                            || prior.syntax().text().trim() == value.syntax().text().trim()
                        {
                            continue;
                        }
                        // Every affected physical edge must have a winning intersection rule.
                        let affected = match (&target, &previous) {
                            (Paint::BorderColor(a), Paint::BorderColor(b)) => a & b,
                            _ => 1,
                        };
                        let missing = (0..8).any(|bit| {
                            let mask = 1 << bit;
                            if affected & mask == 0 {
                                return false;
                            }
                            let covering: Vec<_> = ordered
                                .iter()
                                .skip(i + 1)
                                .filter(|later| {
                                    later.paint().iter().any(|(paint, _)| match paint {
                                        Paint::BorderColor(edges) => {
                                            matches!(target, Paint::BorderColor(_))
                                                && edges & mask != 0
                                        }
                                        _ => paint == &target,
                                    })
                                })
                                .map(|later| later.guard.clone())
                                .collect();
                            !overlap.is_covered_by(&covering)
                        });
                        if missing
                            && let Some(diagnostic) = self.diagnostic(
                                code,
                                &rule.site,
                                format!("`{}` masks earlier feedback. Add an intersection rule after both states or exclude the overlapping state", rule.key),
                            )
                            && reported.insert(key)
                        {
                            self.diagnostics.push(diagnostic);
                        }
                    }
                }
            }
        }
    }
}
