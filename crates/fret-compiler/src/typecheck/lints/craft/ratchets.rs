//! Systemic UX craft ratchets:
//! - `border_start_text_clearance`: prevents visible inline-start borders from colliding with painted text.
//! - `resize_handle_discoverability`: enforces positive layout extent, >= 10dp hit targets, and resting
//!   visual indicators on resize/drag handles across every reachable enabled branch.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{collections::BTreeMap, rc::Rc};

use super::super::length_tokens::LengthBounds;
use super::super::{actual_value, branches};
use super::guards::{
    DISABLED, FOCUS_VISIBLE, FOCUSED, Guard, HOVER, INVALID, PRESSED, RTL, branch_guards,
    match_arm_guards,
};
use super::{
    AstNode, Expr, K, Lints, Rule, Source, SyntaxNode, ast, dot, inline_property, key, literal,
    name, record_fields, rules, skins, ungroup,
};

const CLEARANCE_RULE: &str = "border_start_text_clearance";
const RESIZE_RULE: &str = "resize_handle_discoverability";
const MIN_HANDLE_TARGET_DP: f64 = 10.0;
const MAX_PARTITIONS: usize = 16;

#[derive(Clone)]
struct ScopedRule {
    module: usize,
    bindings: Rc<skins::Bindings>,
    guard: Guard,
    key: String,
    value: Expr,
}

#[derive(Clone)]
struct ScopedValue {
    module: usize,
    bindings: Rc<skins::Bindings>,
    expr: Expr,
}

#[derive(Clone, Copy, Debug)]
enum AxisBound {
    Missing,
    Known(LengthBounds),
    Unknown,
}

impl AxisBound {
    fn floor_dp(self) -> Option<f64> {
        match self {
            Self::Missing => Some(0.0),
            Self::Known(b) => Some(b.min),
            Self::Unknown => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct InsetsBounds {
    left: AxisBound,
    right: AxisBound,
    top: AxisBound,
    bottom: AxisBound,
}

impl Default for InsetsBounds {
    fn default() -> Self {
        Self {
            left: AxisBound::Missing,
            right: AxisBound::Missing,
            top: AxisBound::Missing,
            bottom: AxisBound::Missing,
        }
    }
}

impl InsetsBounds {
    fn start(self, rtl: bool) -> AxisBound {
        if rtl { self.right } else { self.left }
    }

    fn apply_all(&mut self, bound: AxisBound) {
        self.left = bound;
        self.right = bound;
        self.top = bound;
        self.bottom = bound;
    }

    fn apply_x(&mut self, bound: AxisBound) {
        self.left = bound;
        self.right = bound;
    }

    fn apply_y(&mut self, bound: AxisBound) {
        self.top = bound;
        self.bottom = bound;
    }

    fn apply_start(&mut self, rtl: bool, bound: AxisBound) {
        if rtl {
            self.right = bound;
        } else {
            self.left = bound;
        }
    }

    fn apply_end(&mut self, rtl: bool, bound: AxisBound) {
        if rtl {
            self.left = bound;
        } else {
            self.right = bound;
        }
    }
}

#[derive(Clone, Default)]
struct BorderSide {
    width: Option<ScopedValue>,
    color: Option<ScopedValue>,
}

#[derive(Clone, Default)]
struct BorderState {
    left: BorderSide,
    right: BorderSide,
    top: BorderSide,
    bottom: BorderSide,
}

impl BorderState {
    fn start(&self, rtl: bool) -> &BorderSide {
        if rtl { &self.right } else { &self.left }
    }

    fn start_mut(&mut self, rtl: bool) -> &mut BorderSide {
        if rtl { &mut self.right } else { &mut self.left }
    }

    fn end_mut(&mut self, rtl: bool) -> &mut BorderSide {
        if rtl { &mut self.left } else { &mut self.right }
    }

    fn apply_all_width(&mut self, v: ScopedValue) {
        self.left.width = Some(v.clone());
        self.right.width = Some(v.clone());
        self.top.width = Some(v.clone());
        self.bottom.width = Some(v);
    }

    fn apply_all_color(&mut self, v: ScopedValue) {
        self.left.color = Some(v.clone());
        self.right.color = Some(v.clone());
        self.top.color = Some(v.clone());
        self.bottom.color = Some(v);
    }

    fn apply_record(&mut self, side: Option<&str>, rtl: bool, val: &ScopedValue) {
        let mut width: Option<ScopedValue> = None;
        let mut color: Option<ScopedValue> = None;
        for (field, fv) in record_fields(&val.expr) {
            let scoped = ScopedValue {
                module: val.module,
                bindings: Rc::clone(&val.bindings),
                expr: fv,
            };
            if field == "width" {
                width = Some(scoped);
            } else if field == "color" {
                color = Some(scoped);
            }
        }
        match side {
            None => {
                if let Some(w) = width {
                    self.apply_all_width(w);
                }
                if let Some(c) = color {
                    self.apply_all_color(c);
                }
            }
            Some("start") => {
                let s = self.start_mut(rtl);
                if let Some(w) = width {
                    s.width = Some(w);
                }
                if let Some(c) = color {
                    s.color = Some(c);
                }
            }
            Some("end") => {
                let s = self.end_mut(rtl);
                if let Some(w) = width {
                    s.width = Some(w);
                }
                if let Some(c) = color {
                    s.color = Some(c);
                }
            }
            Some("left") => {
                if let Some(w) = width {
                    self.left.width = Some(w);
                }
                if let Some(c) = color {
                    self.left.color = Some(c);
                }
            }
            Some("right") => {
                if let Some(w) = width {
                    self.right.width = Some(w);
                }
                if let Some(c) = color {
                    self.right.color = Some(c);
                }
            }
            Some("top") => {
                if let Some(w) = width {
                    self.top.width = Some(w);
                }
                if let Some(c) = color {
                    self.top.color = Some(c);
                }
            }
            Some("bottom") => {
                if let Some(w) = width {
                    self.bottom.width = Some(w);
                }
                if let Some(c) = color {
                    self.bottom.color = Some(c);
                }
            }
            _ => {}
        }
    }

    fn apply_prop(&mut self, key: &str, rtl: bool, val: &ScopedValue) {
        match key {
            "border" => self.apply_record(None, rtl, val),
            "border_start" => self.apply_record(Some("start"), rtl, val),
            "border_end" => self.apply_record(Some("end"), rtl, val),
            "border_left" => self.apply_record(Some("left"), rtl, val),
            "border_right" => self.apply_record(Some("right"), rtl, val),
            "border_top" => self.apply_record(Some("top"), rtl, val),
            "border_bottom" => self.apply_record(Some("bottom"), rtl, val),
            "border_width" => self.apply_all_width(val.clone()),
            "border_color" => self.apply_all_color(val.clone()),
            "border_x_width" => {
                self.left.width = Some(val.clone());
                self.right.width = Some(val.clone());
            }
            "border_y_width" => {
                self.top.width = Some(val.clone());
                self.bottom.width = Some(val.clone());
            }
            "border_x_color" => {
                self.left.color = Some(val.clone());
                self.right.color = Some(val.clone());
            }
            "border_y_color" => {
                self.top.color = Some(val.clone());
                self.bottom.color = Some(val.clone());
            }
            "border_start_width" => self.start_mut(rtl).width = Some(val.clone()),
            "border_end_width" => self.end_mut(rtl).width = Some(val.clone()),
            "border_left_width" => self.left.width = Some(val.clone()),
            "border_right_width" => self.right.width = Some(val.clone()),
            "border_top_width" => self.top.width = Some(val.clone()),
            "border_bottom_width" => self.bottom.width = Some(val.clone()),
            "border_start_color" => self.start_mut(rtl).color = Some(val.clone()),
            "border_end_color" => self.end_mut(rtl).color = Some(val.clone()),
            "border_left_color" => self.left.color = Some(val.clone()),
            "border_right_color" => self.right.color = Some(val.clone()),
            "border_top_color" => self.top.color = Some(val.clone()),
            "border_bottom_color" => self.bottom.color = Some(val.clone()),
            _ => {}
        }
    }

    fn any_visible(
        &self,
        lints: &Lints<'_, '_>,
        defaults: &BTreeMap<String, (usize, Expr)>,
    ) -> bool {
        [&self.left, &self.right, &self.top, &self.bottom]
            .into_iter()
            .any(|side| side_is_visible(lints, side, defaults))
    }
}

fn source_for<'a>(lints: &Lints<'a, '_>, module: usize) -> Source<'a> {
    Source {
        program: lints.source.program,
        module,
    }
}

fn side_is_visible(
    lints: &Lints<'_, '_>,
    side: &BorderSide,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    let Some(width) = &side.width else {
        return false;
    };
    let width_src = source_for(lints, width.module);
    if lints
        .length_tokens
        .resolve_bounds(width_src, &width.expr, defaults, Some(&width.bindings))
        .is_some_and(|b| b.max <= 0.0)
    {
        return false;
    }
    // At runtime, omitted border color defaults to Color::TRANSPARENT.
    let Some(color) = &side.color else {
        return false;
    };
    let color_src = source_for(lints, color.module);
    !lints.length_tokens.color_always_transparent(
        color_src,
        &color.expr,
        defaults,
        Some(&color.bindings),
    )
}

fn resolve_axis_bound(
    lints: &Lints<'_, '_>,
    val: &ScopedValue,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> AxisBound {
    let src = source_for(lints, val.module);
    match lints
        .length_tokens
        .resolve_bounds(src, &val.expr, defaults, Some(&val.bindings))
    {
        Some(bounds) => AxisBound::Known(bounds),
        None => AxisBound::Unknown,
    }
}

fn apply_insets_value(
    lints: &Lints<'_, '_>,
    insets: &mut InsetsBounds,
    val: &ScopedValue,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) {
    let fields: Vec<_> = record_fields(&val.expr).collect();
    if !fields.is_empty() {
        for (field, fv) in fields {
            let scoped = ScopedValue {
                module: val.module,
                bindings: Rc::clone(&val.bindings),
                expr: fv,
            };
            let bound = resolve_axis_bound(lints, &scoped, defaults);
            match field.as_str() {
                "x" => insets.apply_x(bound),
                "y" => insets.apply_y(bound),
                "start" => insets.apply_start(rtl, bound),
                "end" => insets.apply_end(rtl, bound),
                "left" => insets.left = bound,
                "right" => insets.right = bound,
                "top" => insets.top = bound,
                "bottom" => insets.bottom = bound,
                _ => {}
            }
        }
        return;
    }
    insets.apply_all(resolve_axis_bound(lints, val, defaults));
}

fn apply_pad_prop(
    lints: &Lints<'_, '_>,
    insets: &mut InsetsBounds,
    key: &str,
    val: &ScopedValue,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) {
    match key {
        "pad" | "padding" => apply_insets_value(lints, insets, val, rtl, defaults),
        "pad_x" => insets.apply_x(resolve_axis_bound(lints, val, defaults)),
        "pad_y" => insets.apply_y(resolve_axis_bound(lints, val, defaults)),
        "pad_start" => insets.apply_start(rtl, resolve_axis_bound(lints, val, defaults)),
        "pad_end" => insets.apply_end(rtl, resolve_axis_bound(lints, val, defaults)),
        "pad_left" => insets.left = resolve_axis_bound(lints, val, defaults),
        "pad_right" => insets.right = resolve_axis_bound(lints, val, defaults),
        "pad_top" => insets.top = resolve_axis_bound(lints, val, defaults),
        "pad_bottom" => insets.bottom = resolve_axis_bound(lints, val, defaults),
        _ => {}
    }
}

fn apply_margin_prop(
    lints: &Lints<'_, '_>,
    insets: &mut InsetsBounds,
    key: &str,
    val: &ScopedValue,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) {
    match key {
        "margin" => apply_insets_value(lints, insets, val, rtl, defaults),
        "margin_x" => insets.apply_x(resolve_axis_bound(lints, val, defaults)),
        "margin_y" => insets.apply_y(resolve_axis_bound(lints, val, defaults)),
        "margin_start" => insets.apply_start(rtl, resolve_axis_bound(lints, val, defaults)),
        "margin_end" => insets.apply_end(rtl, resolve_axis_bound(lints, val, defaults)),
        "margin_left" => insets.left = resolve_axis_bound(lints, val, defaults),
        "margin_right" => insets.right = resolve_axis_bound(lints, val, defaults),
        "margin_top" => insets.top = resolve_axis_bound(lints, val, defaults),
        "margin_bottom" => insets.bottom = resolve_axis_bound(lints, val, defaults),
        _ => {}
    }
}

fn collect_block_lets(
    module: usize,
    syntax: &SyntaxNode,
    defaults: &mut BTreeMap<String, (usize, Expr)>,
) {
    for child in syntax.children() {
        if let Some(binding) = ast::Let::cast(child)
            && let Some(binder) = binding.pattern().and_then(|p| p.binder())
            && let Some(value) = binding.expression()
        {
            defaults.insert(binder.syntax().text().trim().to_owned(), (module, value));
        }
    }
}

fn enclosing_defaults(module: usize, node: &SyntaxNode) -> BTreeMap<String, (usize, Expr)> {
    let mut defaults = BTreeMap::new();
    let mut chain = Vec::new();
    let mut component = None;
    for ancestor in node.ancestors() {
        chain.push(ancestor.clone());
        if let Some(comp) = ast::Component::cast(ancestor) {
            component = Some(comp);
            break;
        }
    }
    let Some(component) = component else {
        return defaults;
    };
    if let Some(params) = component.parameters() {
        for param in params.parameters() {
            if let (Some(ident), Some(value)) = (param.name(), param.default_value()) {
                defaults.insert(name(ident), (module, value));
            }
        }
    }
    for ancestor in chain.into_iter().rev() {
        collect_block_lets(module, &ancestor, &mut defaults);
    }
    defaults
}

fn enclosing_bool_defaults(node: &SyntaxNode) -> BTreeMap<String, bool> {
    let mut out = BTreeMap::new();
    for ancestor in node.ancestors() {
        if let Some(comp) = ast::Component::cast(ancestor) {
            if let Some(params) = comp.parameters() {
                for param in params.parameters() {
                    if let (Some(ident), Some(value)) = (param.name(), param.default_value())
                        && let Some(tok) = literal(&value)
                    {
                        match tok.text() {
                            "true" => {
                                out.insert(name(ident), true);
                            }
                            "false" => {
                                out.insert(name(ident), false);
                            }
                            _ => {}
                        }
                    }
                }
            }
            break;
        }
    }
    out
}

fn collect_inline_args(node: &ast::Node) -> Vec<(String, Expr)> {
    node.actuals()
        .iter()
        .flat_map(ast::Actuals::arguments)
        .filter_map(|arg| Some((key(arg.key())?, actual_value(&arg)?)))
        .collect()
}

fn collect_guarded_skin_expr(
    lints: &Lints<'_, '_>,
    bindings: &skins::Bindings,
    base_guard: &Guard,
    expr: &Expr,
    depth: usize,
    out: &mut Vec<(Guard, Vec<ScopedRule>)>,
) {
    if depth >= 8 || base_guard.is_empty() || out.len() >= 32 {
        return;
    }
    let Some(inner) = ungroup(expr.clone()) else {
        return;
    };
    match inner {
        Expr::Literal(value) if value.value().is_some_and(|t| t.text() == "null") => {
            out.push((base_guard.clone(), Vec::new()));
        }
        Expr::List(list) => {
            let mut stacks: Vec<(Guard, Vec<ScopedRule>)> = vec![(base_guard.clone(), Vec::new())];
            for entry in list.items() {
                let ast::ListItem::Value(item_expr) = entry else {
                    return;
                };
                let mut item_variants = Vec::new();
                collect_guarded_skin_expr(
                    lints,
                    bindings,
                    base_guard,
                    &item_expr,
                    depth + 1,
                    &mut item_variants,
                );
                if item_variants.is_empty() {
                    return;
                }
                let mut next = Vec::new();
                for (g1, r1) in &stacks {
                    for (g2, r2) in &item_variants {
                        if let Some(combined_g) = g1.and(g2)
                            && !combined_g.is_empty()
                        {
                            let mut combined_rules = r1.clone();
                            combined_rules.extend(r2.iter().cloned());
                            next.push((combined_g, combined_rules));
                            if next.len() >= 32 {
                                break;
                            }
                        }
                    }
                    if next.len() >= 32 {
                        break;
                    }
                }
                stacks = next;
                if stacks.is_empty() {
                    return;
                }
            }
            out.extend(stacks);
        }
        Expr::Ternary(ternary) => {
            let mut operands = ternary.operands();
            if let (Some(cond), Some(yes_expr), Some(no_expr)) =
                (operands.next(), operands.next(), operands.next())
            {
                let (yes_g, no_g) =
                    branch_guards(&cond, bindings, 0, ternary.syntax().range().start);
                if let Some(g) = base_guard.and(&yes_g)
                    && !g.is_empty()
                {
                    collect_guarded_skin_expr(lints, bindings, &g, &yes_expr, depth + 1, out);
                }
                if let Some(g) = base_guard.and(&no_g)
                    && !g.is_empty()
                {
                    collect_guarded_skin_expr(lints, bindings, &g, &no_expr, depth + 1, out);
                }
            }
        }
        Expr::Match(choice) => {
            let arms = match_arm_guards(&choice, base_guard, bindings, 0);
            for (arm_guard, arm_expr) in arms {
                collect_guarded_skin_expr(lints, bindings, &arm_guard, &arm_expr, depth + 1, out);
            }
        }
        _ => {
            let variants = skins::variants(lints.source, expr.clone());
            for variant in variants {
                if !variant.iter().all(|item| item.syntax.is_some()) {
                    continue;
                }
                let mut variant_rules = Vec::new();
                for item in &variant {
                    let scope = item.bindings.scope_id();
                    let raw = rules(
                        item.source.module,
                        item.syntax.clone().into_iter(),
                        &item.bindings,
                        scope,
                    );
                    for r in raw {
                        variant_rules.push(ScopedRule {
                            module: r.module,
                            bindings: Rc::clone(&item.bindings),
                            guard: r.guard,
                            key: r.key,
                            value: r.value,
                        });
                    }
                }
                out.push((base_guard.clone(), variant_rules));
            }
        }
    }
}

fn collect_guarded_skin_variants(
    lints: &Lints<'_, '_>,
    node: &ast::Node,
) -> Vec<(Guard, Vec<ScopedRule>)> {
    let Some(skin) = inline_property(node, &["skin"]) else {
        return vec![(Guard::default(), Vec::new())];
    };
    let mut out = Vec::new();
    let default_bindings = skins::Bindings::default();
    collect_guarded_skin_expr(
        lints,
        &default_bindings,
        &Guard::default(),
        &skin,
        0,
        &mut out,
    );
    if out.is_empty() {
        out.push((Guard::default(), Vec::new()));
    }
    out
}

fn expand_expr_rules(
    module: usize,
    bindings: &Rc<skins::Bindings>,
    base_guard: &Guard,
    key: &str,
    expr: &Expr,
    depth: usize,
    out: &mut Vec<ScopedRule>,
) {
    if depth >= 6 || base_guard.is_empty() {
        return;
    }
    let Some(inner) = ungroup(expr.clone()) else {
        return;
    };
    let scope = bindings.scope_id();
    match inner {
        Expr::Ternary(ternary) => {
            let mut operands = ternary.operands();
            if let (Some(cond), Some(yes_expr), Some(no_expr)) =
                (operands.next(), operands.next(), operands.next())
            {
                let (yes_g, no_g) =
                    branch_guards(&cond, bindings, scope, ternary.syntax().range().start);
                if let Some(g) = base_guard.and(&yes_g)
                    && !g.is_empty()
                {
                    expand_expr_rules(module, bindings, &g, key, &yes_expr, depth + 1, out);
                }
                if let Some(g) = base_guard.and(&no_g)
                    && !g.is_empty()
                {
                    expand_expr_rules(module, bindings, &g, key, &no_expr, depth + 1, out);
                }
                return;
            }
        }
        Expr::Match(choice) => {
            let arms = match_arm_guards(&choice, base_guard, bindings, scope);
            if !arms.is_empty() {
                for (arm_guard, arm_expr) in arms {
                    expand_expr_rules(module, bindings, &arm_guard, key, &arm_expr, depth + 1, out);
                }
                return;
            }
        }
        _ => {}
    }
    out.push(ScopedRule {
        module,
        bindings: Rc::clone(bindings),
        guard: base_guard.clone(),
        key: key.to_owned(),
        value: expr.clone(),
    });
}

fn expand_all_rules(
    node_module: usize,
    skin_rules: &[ScopedRule],
    args: &[(String, Expr)],
    inline_rules: &[Rule],
    keys_of_interest: &[&str],
) -> Vec<ScopedRule> {
    let default_bindings = Rc::new(skins::Bindings::default());
    let mut expanded = Vec::new();
    for rule in skin_rules {
        if keys_of_interest.contains(&rule.key.as_str()) {
            expand_expr_rules(
                rule.module,
                &rule.bindings,
                &rule.guard,
                &rule.key,
                &rule.value,
                0,
                &mut expanded,
            );
        }
    }
    let unconditional = Guard::default();
    for (k, v) in args {
        if keys_of_interest.contains(&k.as_str()) {
            expand_expr_rules(
                node_module,
                &default_bindings,
                &unconditional,
                k,
                v,
                0,
                &mut expanded,
            );
        }
    }
    for rule in inline_rules {
        if keys_of_interest.contains(&rule.key.as_str()) {
            expand_expr_rules(
                rule.module,
                &default_bindings,
                &rule.guard,
                &rule.key,
                &rule.value,
                0,
                &mut expanded,
            );
        }
    }
    expanded
}

fn resting_enabled_base() -> Guard {
    let mut base = Guard::default();
    for bit in [DISABLED, HOVER, PRESSED] {
        if let Some(neg) = Guard::bit(bit).not()
            && let Some(next) = base.and(&neg)
        {
            base = next;
        }
    }
    base
}

fn clearance_resting_base(node: &ast::Node) -> Guard {
    let mut base = resting_enabled_base();
    for bit in [FOCUSED, FOCUS_VISIBLE, INVALID] {
        if let Some(neg) = Guard::bit(bit).not()
            && let Some(next) = base.and(&neg)
        {
            base = next;
        }
    }
    // On a node that binds `disabled: <expr>` or `aria_invalid: <expr>`, the non-disabled
    // and non-invalid resting state implies `!<expr>`.
    let default_bindings = skins::Bindings::default();
    for prop in ["disabled", "aria_invalid"] {
        if let Some(expr) = inline_property(node, &[prop]) {
            let (_, no_g) = branch_guards(&expr, &default_bindings, 0, expr.syntax().range().start);
            if let Some(next) = base.and(&no_g)
                && !next.is_empty()
            {
                base = next;
            }
        }
    }
    base
}

/// Refines `base` into disjoint reachable state partitions induced by the guards in `rules`.
fn partition_guards(base: Guard, rules: &[ScopedRule]) -> Vec<Guard> {
    let mut partitions = vec![base];
    for rule in rules {
        if rule.guard.is_unconditional() || rule.guard.is_empty() {
            continue;
        }
        let mut next = Vec::with_capacity(partitions.len());
        let mut split_exceeded = false;
        for part in &partitions {
            let Some(with_rule) = part.and(&rule.guard) else {
                next.push(part.clone());
                continue;
            };
            if with_rule.is_empty() {
                next.push(part.clone());
                continue;
            }
            let without_rule = part.difference(std::slice::from_ref(&rule.guard));
            if without_rule.is_empty() {
                next.push(part.clone());
                continue;
            }
            if next.len() + 2 > MAX_PARTITIONS {
                split_exceeded = true;
                break;
            }
            next.push(with_rule);
            next.push(without_rule);
        }
        if !split_exceeded && !next.is_empty() {
            partitions = next;
        }
    }
    partitions
}

fn resolve_rule_in_partition(
    rules: &[ScopedRule],
    part: &Guard,
    prop: &str,
) -> Option<ScopedValue> {
    let mut chosen = None;
    for rule in rules {
        if rule.key == prop && part.is_covered_by(std::slice::from_ref(&rule.guard)) {
            chosen = Some(ScopedValue {
                module: rule.module,
                bindings: Rc::clone(&rule.bindings),
                expr: rule.value.clone(),
            });
        }
    }
    chosen
}

fn is_unrendered_in_partition(rules: &[ScopedRule], part: &Guard) -> bool {
    if let Some(display) = resolve_rule_in_partition(rules, part, "display")
        && dot(&display.expr).as_deref() == Some("none")
    {
        return true;
    }
    if let Some(visible) = resolve_rule_in_partition(rules, part, "visible")
        && literal(&visible.expr).is_some_and(|tok| tok.text() == "false")
    {
        return true;
    }
    false
}

fn is_hidden_in_partition(
    lints: &Lints<'_, '_>,
    rules: &[ScopedRule],
    part: &Guard,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    if is_unrendered_in_partition(rules, part) {
        return true;
    }
    if let Some(opacity) = resolve_rule_in_partition(rules, part, "opacity") {
        let src = source_for(lints, opacity.module);
        if lints
            .length_tokens
            .resolve_scalar(src, &opacity.expr, defaults, Some(&opacity.bindings))
            .is_some_and(|(_, hi)| hi <= 0.0)
        {
            return true;
        }
    }
    false
}

fn partition_rtl_modes(
    rules: &[ScopedRule],
    part: &Guard,
    ancestor_rtl: Option<bool>,
) -> Vec<bool> {
    if let Some(dir) = resolve_rule_in_partition(rules, part, "direction")
        && let Some(case) = dot(&dir.expr)
    {
        return match case.as_str() {
            "rtl" => vec![true],
            "ltr" => vec![false],
            _ => vec![ancestor_rtl.unwrap_or(false)],
        };
    }
    let rtl_guard = Guard::bit(RTL);
    if part.is_covered_by(std::slice::from_ref(&rtl_guard)) {
        return vec![true];
    }
    if !part.overlaps(&rtl_guard) {
        return vec![false];
    }
    match ancestor_rtl {
        Some(rtl) => vec![rtl],
        None => vec![false],
    }
}

fn inherited_rtl(node: &SyntaxNode) -> Option<bool> {
    for ancestor in node.ancestors().skip(1) {
        if let Some(parent) = ast::Node::cast(ancestor)
            && let Some(dir) = inline_property(&parent, &["direction"])
            && let Some(case) = dot(&dir)
        {
            if case == "rtl" {
                return Some(true);
            }
            if case == "ltr" {
                return Some(false);
            }
        }
    }
    None
}

fn is_aligned_away_from_start(align_expr: Option<&Expr>, rtl: bool) -> bool {
    let Some(case) = align_expr.and_then(dot) else {
        return false;
    };
    match case.as_str() {
        "center" | "end" => true,
        "right" => !rtl,
        "left" => rtl,
        _ => false,
    }
}

fn child_is_hidden_at_rest(
    lints: &Lints<'_, '_>,
    child: &ast::Node,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    let args = collect_inline_args(child);
    let inline = rules(
        lints.source.module,
        child.items().map(|item| item.syntax().clone()),
        &skins::Bindings::default(),
        0,
    );
    let variants = collect_guarded_skin_variants(lints, child);
    let base = resting_enabled_base();
    const VIS_KEYS: &[&str] = &["display", "visible", "opacity"];
    // Child is hidden at rest only if hidden across EVERY reachable skin variant & resting partition.
    variants.iter().all(|(variant_guard, skin_rules)| {
        let Some(scoped_base) = base.and(variant_guard) else {
            return true;
        };
        if scoped_base.is_empty() {
            return true;
        }
        let expanded = expand_all_rules(lints.source.module, skin_rules, &args, &inline, VIS_KEYS);
        let parts = partition_guards(scoped_base, &expanded);
        parts
            .iter()
            .all(|part| is_hidden_in_partition(lints, &expanded, part, defaults))
    })
}

fn child_has_own_start_clearance(
    lints: &Lints<'_, '_>,
    child: &ast::Node,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    const KEYS: &[&str] = &[
        "pad",
        "padding",
        "pad_x",
        "pad_y",
        "pad_start",
        "pad_end",
        "pad_left",
        "pad_right",
        "pad_top",
        "pad_bottom",
        "margin",
        "margin_x",
        "margin_y",
        "margin_start",
        "margin_end",
        "margin_left",
        "margin_right",
        "margin_top",
        "margin_bottom",
    ];
    let args = collect_inline_args(child);
    let inline = rules(
        lints.source.module,
        child.items().map(|item| item.syntax().clone()),
        &skins::Bindings::default(),
        0,
    );
    let variants = collect_guarded_skin_variants(lints, child);
    let base = resting_enabled_base();
    // Safe only if EVERY reachable skin variant / resting partition has positive (or unknown) start clearance.
    variants.iter().all(|(variant_guard, skin_rules)| {
        let Some(scoped_base) = base.and(variant_guard) else {
            return true;
        };
        if scoped_base.is_empty() {
            return true;
        }
        let expanded = expand_all_rules(lints.source.module, skin_rules, &args, &inline, KEYS);
        let parts = partition_guards(scoped_base, &expanded);
        parts.iter().all(|part| {
            let mut pad = InsetsBounds::default();
            let mut margin = InsetsBounds::default();
            for rule in &expanded {
                if !part.is_covered_by(std::slice::from_ref(&rule.guard)) {
                    continue;
                }
                let val = ScopedValue {
                    module: rule.module,
                    bindings: Rc::clone(&rule.bindings),
                    expr: rule.value.clone(),
                };
                if rule.key.starts_with("pad") {
                    apply_pad_prop(lints, &mut pad, &rule.key, &val, rtl, defaults);
                } else if rule.key.starts_with("margin") {
                    apply_margin_prop(lints, &mut margin, &rule.key, &val, rtl, defaults);
                }
            }
            match (pad.start(rtl), margin.start(rtl)) {
                (AxisBound::Unknown, _) | (_, AxisBound::Unknown) => true,
                (p, m) => p.floor_dp().unwrap_or(0.0) + m.floor_dp().unwrap_or(0.0) > 0.0,
            }
        })
    })
}

fn sibling_has_provable_inline_extent(
    lints: &Lints<'_, '_>,
    child: &ast::Node,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    if child_is_hidden_at_rest(lints, child, defaults) {
        return false;
    }
    let tag = child.name().map(name);
    if matches!(tag.as_deref(), Some("icon" | "Icon" | "NamedIcon")) {
        // Unless explicitly given 0 width/size, icons occupy positive inline space.
        let zero = ["w", "size"].into_iter().any(|prop| {
            inline_property(child, &[prop]).is_some_and(|expr| {
                lints
                    .length_tokens
                    .resolve_bounds(lints.source, &expr, defaults, None)
                    .is_some_and(|b| b.min <= 0.0)
            })
        });
        return !zero;
    }
    for prop in ["w", "size"] {
        if let Some(expr) = inline_property(child, &[prop])
            && lints
                .length_tokens
                .resolve_bounds(lints.source, &expr, defaults, None)
                .is_some_and(|b| b.min > 0.0)
        {
            return true;
        }
    }
    false
}

/// Checks whether a container directly hosts a painted text node that can sit flush against the inline-start border.
fn directly_hosts_start_edge_text(
    lints: &Lints<'_, '_>,
    syntax: &SyntaxNode,
    horizontal_flow: bool,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    match syntax.kind() {
        K::Body | K::NodeBody | K::FillSlot | K::ForNode => {
            let mut local = defaults.clone();
            collect_block_lets(lints.source.module, syntax, &mut local);
            for child in syntax.children() {
                if directly_hosts_start_edge_text(lints, &child, horizontal_flow, rtl, &local) {
                    return true;
                }
                // In a horizontal container (`row` / horizontal `flow`), once an unconditional painted
                // sibling with provable positive width appears before later siblings, subsequent siblings
                // are pushed away from the inline-start border.
                if horizontal_flow
                    && child.kind() == K::Node
                    && let Some(node) = ast::Node::cast(child)
                    && sibling_has_provable_inline_extent(lints, &node, &local)
                {
                    return false;
                }
            }
            false
        }
        K::IfNode | K::MatchNode => branches(syntax).flatten().any(|branch| {
            directly_hosts_start_edge_text(lints, &branch, horizontal_flow, rtl, defaults)
        }),
        K::Slot => ast::Slot::cast(syntax.clone())
            .and_then(|slot| slot.body())
            .is_some_and(|body| {
                directly_hosts_start_edge_text(lints, body.syntax(), horizontal_flow, rtl, defaults)
            }),
        K::Node => {
            let Some(child) = ast::Node::cast(syntax.clone()) else {
                return false;
            };
            let tag = child.name().map(name);
            if !matches!(tag.as_deref(), Some("text" | "rich_text")) {
                return false;
            }
            // Note: `a11y: .decorative` text is still painted visually, so only skip non-painted text!
            if child_is_hidden_at_rest(lints, &child, defaults) {
                return false;
            }
            let text_aligned_away = ["text_align", "align_x", "anchor"].into_iter().any(|prop| {
                let expr = inline_property(&child, &[prop]);
                is_aligned_away_from_start(expr.as_ref(), rtl)
            });
            !text_aligned_away && !child_has_own_start_clearance(lints, &child, rtl, defaults)
        }
        _ => false,
    }
}

fn has_resting_paint_ignoring_opacity_in_partition(
    lints: &Lints<'_, '_>,
    rules: &[ScopedRule],
    part: &Guard,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    if is_unrendered_in_partition(rules, part) {
        return false;
    }
    let mut bg_visible = false;
    let mut border = BorderState::default();
    for rule in rules {
        if !part.is_covered_by(std::slice::from_ref(&rule.guard)) {
            continue;
        }
        let val = ScopedValue {
            module: rule.module,
            bindings: Rc::clone(&rule.bindings),
            expr: rule.value.clone(),
        };
        match rule.key.as_str() {
            "bg" | "background" => {
                let src = source_for(lints, val.module);
                bg_visible = !lints.length_tokens.color_always_transparent(
                    src,
                    &val.expr,
                    defaults,
                    Some(&val.bindings),
                );
            }
            k if k.starts_with("border") => border.apply_prop(k, rtl, &val),
            _ => {}
        }
    }
    bg_visible || border.any_visible(lints, defaults)
}

fn has_resting_paint_in_partition(
    lints: &Lints<'_, '_>,
    rules: &[ScopedRule],
    part: &Guard,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    if is_hidden_in_partition(lints, rules, part, defaults) {
        return false;
    }
    has_resting_paint_ignoring_opacity_in_partition(lints, rules, part, rtl, defaults)
}

fn body_has_resting_indicator(
    lints: &Lints<'_, '_>,
    syntax: &SyntaxNode,
    rtl: bool,
    defaults: &BTreeMap<String, (usize, Expr)>,
) -> bool {
    match syntax.kind() {
        K::Body | K::NodeBody | K::FillSlot | K::ForNode => {
            let mut local = defaults.clone();
            collect_block_lets(lints.source.module, syntax, &mut local);
            syntax
                .children()
                .any(|child| body_has_resting_indicator(lints, &child, rtl, &local))
        }
        K::IfNode | K::MatchNode => branches(syntax)
            .flatten()
            .any(|branch| body_has_resting_indicator(lints, &branch, rtl, defaults)),
        K::Slot => ast::Slot::cast(syntax.clone())
            .and_then(|slot| slot.body())
            .is_some_and(|body| body_has_resting_indicator(lints, body.syntax(), rtl, defaults)),
        K::Node => {
            let Some(child) = ast::Node::cast(syntax.clone()) else {
                return false;
            };
            if child_is_hidden_at_rest(lints, &child, defaults) {
                return false;
            }
            let tag = child.name().map(name);
            if matches!(
                tag.as_deref(),
                Some("icon" | "Icon" | "NamedIcon" | "text" | "rich_text")
            ) {
                let transparent_fg = inline_property(&child, &["color"]).is_some_and(|expr| {
                    lints.length_tokens.color_always_transparent(
                        lints.source,
                        &expr,
                        defaults,
                        None,
                    )
                });
                return !transparent_fg;
            }
            let args = collect_inline_args(&child);
            let inline = rules(
                lints.source.module,
                child.items().map(|item| item.syntax().clone()),
                &skins::Bindings::default(),
                0,
            );
            let variants = collect_guarded_skin_variants(lints, &child);
            let base = resting_enabled_base();
            const PAINT_KEYS: &[&str] = &[
                "display",
                "visible",
                "opacity",
                "bg",
                "background",
                "border",
                "border_start",
                "border_end",
                "border_left",
                "border_right",
                "border_top",
                "border_bottom",
                "border_width",
                "border_color",
                "border_x_width",
                "border_y_width",
                "border_x_color",
                "border_y_color",
                "border_start_width",
                "border_end_width",
                "border_left_width",
                "border_right_width",
                "border_top_width",
                "border_bottom_width",
                "border_start_color",
                "border_end_color",
                "border_left_color",
                "border_right_color",
                "border_top_color",
                "border_bottom_color",
            ];
            let child_visible = variants.iter().any(|(variant_guard, skin_rules)| {
                let Some(scoped_base) = base.and(variant_guard) else {
                    return false;
                };
                if scoped_base.is_empty() {
                    return false;
                }
                let expanded =
                    expand_all_rules(lints.source.module, skin_rules, &args, &inline, PAINT_KEYS);
                let parts = partition_guards(scoped_base, &expanded);
                parts.iter().any(|part| {
                    has_resting_paint_in_partition(lints, &expanded, part, rtl, defaults)
                })
            });
            if child_visible {
                return true;
            }
            child
                .body()
                .is_some_and(|body| body_has_resting_indicator(lints, body.syntax(), rtl, defaults))
        }
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandleCursor {
    Horizontal,
    Vertical,
    Grab,
}

fn classify_cursor(expr: &Expr) -> Option<HandleCursor> {
    match dot(expr)?.as_str() {
        "col_resize" | "ew_resize" => Some(HandleCursor::Horizontal),
        "row_resize" | "ns_resize" => Some(HandleCursor::Vertical),
        "grab" => Some(HandleCursor::Grab),
        _ => None,
    }
}

impl Lints<'_, '_> {
    pub(super) fn border_start_text_clearance(&mut self, node: &ast::Node, inline: &[Rule]) {
        if !self.enabled(CLEARANCE_RULE) {
            return;
        }
        let Some(tag) = node.name().map(name) else {
            return;
        };
        if !matches!(
            tag.as_str(),
            "row" | "col" | "flow" | "frame" | "box" | "stack" | "grid"
        ) {
            return;
        }
        let Some(body) = node.body() else {
            return;
        };
        let args = collect_inline_args(node);
        let variants = collect_guarded_skin_variants(self, node);
        let defaults = enclosing_defaults(self.source.module, node.syntax());
        let ancestor_rtl = inherited_rtl(node.syntax());
        let base = clearance_resting_base(node);
        let horizontal_flow = tag == "row"
            || (tag == "flow"
                && inline_property(node, &["dir"])
                    .and_then(|e| dot(&e))
                    .as_deref()
                    != Some("col"));

        const CLEARANCE_KEYS: &[&str] = &[
            "display",
            "visible",
            "opacity",
            "direction",
            "align_x",
            "pad",
            "padding",
            "pad_x",
            "pad_y",
            "pad_start",
            "pad_end",
            "pad_left",
            "pad_right",
            "pad_top",
            "pad_bottom",
            "border",
            "border_start",
            "border_end",
            "border_left",
            "border_right",
            "border_top",
            "border_bottom",
            "border_width",
            "border_color",
            "border_x_width",
            "border_y_width",
            "border_x_color",
            "border_y_color",
            "border_start_width",
            "border_end_width",
            "border_left_width",
            "border_right_width",
            "border_top_width",
            "border_bottom_width",
            "border_start_color",
            "border_end_color",
            "border_left_color",
            "border_right_color",
            "border_top_color",
            "border_bottom_color",
        ];

        for (variant_guard, skin_rules) in &variants {
            let Some(scoped_base) = base.and(variant_guard) else {
                continue;
            };
            if scoped_base.is_empty() {
                continue;
            }
            let expanded = expand_all_rules(
                self.source.module,
                skin_rules,
                &args,
                inline,
                CLEARANCE_KEYS,
            );
            let partitions = partition_guards(scoped_base, &expanded);
            for part in &partitions {
                if is_hidden_in_partition(self, &expanded, part, &defaults) {
                    continue;
                }
                for rtl in partition_rtl_modes(&expanded, part, ancestor_rtl) {
                    let align_x =
                        resolve_rule_in_partition(&expanded, part, "align_x").map(|v| v.expr);
                    if is_aligned_away_from_start(align_x.as_ref(), rtl) {
                        continue;
                    }
                    let mut border = BorderState::default();
                    let mut pad = InsetsBounds::default();
                    for rule in &expanded {
                        if !part.is_covered_by(std::slice::from_ref(&rule.guard)) {
                            continue;
                        }
                        let val = ScopedValue {
                            module: rule.module,
                            bindings: Rc::clone(&rule.bindings),
                            expr: rule.value.clone(),
                        };
                        if rule.key.starts_with("border") {
                            border.apply_prop(&rule.key, rtl, &val);
                        } else if rule.key.starts_with("pad") {
                            apply_pad_prop(self, &mut pad, &rule.key, &val, rtl, &defaults);
                        }
                    }
                    if !side_is_visible(self, border.start(rtl), &defaults) {
                        continue;
                    }
                    let Some(floor) = pad.start(rtl).floor_dp() else {
                        continue;
                    };
                    if floor > 0.0 {
                        continue;
                    }
                    if directly_hosts_start_edge_text(
                        self,
                        body.syntax(),
                        horizontal_flow,
                        rtl,
                        &defaults,
                    ) {
                        self.emit(
                            CLEARANCE_RULE,
                            node.syntax(),
                            "container declares a visible inline-start border while hosting text without positive inline-start padding; add a non-zero pad_start, pad_x, or pad floor",
                        );
                        return;
                    }
                }
            }
        }
    }

    pub(super) fn resize_handle_discoverability(&mut self, node: &ast::Node, inline: &[Rule]) {
        if !self.enabled(RESIZE_RULE) {
            return;
        }
        if matches!(
            node.name().map(name).as_deref(),
            Some("render_slot" | "canvas")
        ) {
            return;
        }
        let args = collect_inline_args(node);
        let variants = collect_guarded_skin_variants(self, node);
        let defaults = enclosing_defaults(self.source.module, node.syntax());
        let bool_defaults = enclosing_bool_defaults(node.syntax());
        let ancestor_rtl = inherited_rtl(node.syntax());
        let base = resting_enabled_base();

        const HANDLE_KEYS: &[&str] = &[
            "cursor",
            "display",
            "visible",
            "opacity",
            "direction",
            "w",
            "h",
            "size",
            "hit_slop",
            "bg",
            "background",
            "border",
            "border_start",
            "border_end",
            "border_left",
            "border_right",
            "border_top",
            "border_bottom",
            "border_width",
            "border_color",
            "border_x_width",
            "border_y_width",
            "border_x_color",
            "border_y_color",
            "border_start_width",
            "border_end_width",
            "border_left_width",
            "border_right_width",
            "border_top_width",
            "border_bottom_width",
            "border_start_color",
            "border_end_color",
            "border_left_color",
            "border_right_color",
            "border_top_color",
            "border_bottom_color",
        ];

        let mut emitted_zero = false;
        let mut emitted_narrow = false;
        let mut emitted_invisible = false;

        for (variant_guard, skin_rules) in &variants {
            let Some(scoped_base) = base.and(variant_guard) else {
                continue;
            };
            if scoped_base.is_empty() {
                continue;
            }
            let expanded =
                expand_all_rules(self.source.module, skin_rules, &args, inline, HANDLE_KEYS);
            let partitions = partition_guards(scoped_base, &expanded);
            for part in &partitions {
                // Handles with `display: .none` or `visible: false` are not mounted or hit-testable
                // in this branch (e.g., collapsed SplitPane handles).
                if is_unrendered_in_partition(&expanded, part) {
                    continue;
                }
                let Some(cursor_val) = resolve_rule_in_partition(&expanded, part, "cursor") else {
                    continue;
                };
                let Some(cursor) = classify_cursor(&cursor_val.expr) else {
                    continue;
                };

                let size_val = resolve_rule_in_partition(&expanded, part, "size");
                let w_val =
                    resolve_rule_in_partition(&expanded, part, "w").or_else(|| size_val.clone());
                let h_val = resolve_rule_in_partition(&expanded, part, "h").or(size_val);

                let w_bounds =
                    w_val
                        .as_ref()
                        .and_then(|v| match resolve_axis_bound(self, v, &defaults) {
                            AxisBound::Known(b) => Some(b),
                            _ => None,
                        });
                let h_bounds =
                    h_val
                        .as_ref()
                        .and_then(|v| match resolve_axis_bound(self, v, &defaults) {
                            AxisBound::Known(b) => Some(b),
                            _ => None,
                        });

                // P2-14: Check provable non-positive extent on BOTH axes BEFORE adding hit_slop,
                // because runtime hit testing rejects bounds with width <= 0 or height <= 0 first.
                let zero_extent = w_bounds.is_some_and(|b| b.min <= 0.0)
                    || h_bounds.is_some_and(|b| b.min <= 0.0);
                if zero_extent && !emitted_zero {
                    emitted_zero = true;
                    self.emit(
                        RESIZE_RULE,
                        node.syntax(),
                        "resize/drag handle has non-positive (0dp) layout extent on an axis and cannot receive pointer hits even with hit_slop",
                    );
                }

                for rtl in partition_rtl_modes(&expanded, part, ancestor_rtl) {
                    let mut slop = InsetsBounds::default();
                    if let Some(slop_val) = resolve_rule_in_partition(&expanded, part, "hit_slop") {
                        apply_insets_value(self, &mut slop, &slop_val, rtl, &defaults);
                    }

                    if !zero_extent && !emitted_narrow {
                        let check_x =
                            matches!(cursor, HandleCursor::Horizontal | HandleCursor::Grab);
                        let check_y = matches!(cursor, HandleCursor::Vertical | HandleCursor::Grab);

                        let narrow_x = if check_x
                            && let Some(wb) = w_bounds
                            && let (Some(sl), Some(sr)) =
                                (slop.left.floor_dp(), slop.right.floor_dp())
                        {
                            let total = wb.min + sl + sr;
                            (total < MIN_HANDLE_TARGET_DP).then_some(total)
                        } else {
                            None
                        };
                        let narrow_y = if check_y
                            && let Some(hb) = h_bounds
                            && let (Some(st), Some(sb)) =
                                (slop.top.floor_dp(), slop.bottom.floor_dp())
                        {
                            let total = hb.min + st + sb;
                            (total < MIN_HANDLE_TARGET_DP).then_some(total)
                        } else {
                            None
                        };

                        if let Some(extent) = narrow_x.or(narrow_y) {
                            emitted_narrow = true;
                            self.emit(
                                RESIZE_RULE,
                                node.syntax(),
                                format!(
                                    "resize/drag handle hit target is {extent:.1}dp (< 10dp); widen the handle or increase hit_slop to at least 10dp"
                                ),
                            );
                        }
                    }

                    // P2-19: Check resting visual discoverability on resize AND `.grab` drag handles.
                    if !emitted_invisible {
                        let self_hidden = is_hidden_in_partition(self, &expanded, part, &defaults);
                        let visible_self =
                            has_resting_paint_in_partition(self, &expanded, part, rtl, &defaults);
                        let visible_child = !self_hidden
                            && node.body().is_some_and(|body| {
                                body_has_resting_indicator(self, body.syntax(), rtl, &defaults)
                            });
                        let opt_in_quiet = self_hidden
                            && has_resting_paint_ignoring_opacity_in_partition(
                                self, &expanded, part, rtl, &defaults,
                            )
                            && part.contradicts_bool_defaults(&bool_defaults);
                        if !visible_self && !visible_child && !opt_in_quiet {
                            emitted_invisible = true;
                            self.emit(
                                RESIZE_RULE,
                                node.syntax(),
                                "resize/drag handle is invisible at rest; render a subtle resting hairline or grip indicator so it is discoverable",
                            );
                        }
                    }
                }
            }
        }
    }
}
