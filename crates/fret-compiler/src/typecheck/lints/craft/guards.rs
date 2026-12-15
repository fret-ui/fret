use std::collections::{BTreeMap, BTreeSet};

use crate::typecheck::expr::PSEUDO_STATES;

use super::super::{AstNode, Expr, K, SyntaxNode, ast, dot, literal, skins, ungroup};

// Use the same bit positions as PSEUDO_STATES and skins::Bindings.
pub(super) const HOVER: u16 = 1 << 0;
pub(super) const PRESSED: u16 = 1 << 1;
pub(super) const DISABLED: u16 = 1 << 4;
pub(in crate::typecheck::structure::lints) const RTL: u16 = 1 << 6;
pub(super) const SELECTED: u16 = 1 << 7;
pub(super) const CHECKED: u16 = 1 << 8;
pub(super) const CONTRAST: u16 = 1 << PSEUDO_STATES.len();

// Each clause is a conjunction. Separate clauses retain alternatives such as
// `.selected || .checked`, which both describe a selected visual treatment.
const MAX_CLAUSES: usize = 64;
const MAX_COVER_DEPTH: usize = 8;

#[derive(Clone, Default)]
struct Clause {
    on: u16,
    off: u16,
    host_input: bool,
    // Skin parameters and inline bindings of the same name have separate scopes.
    local: BTreeMap<(usize, String), bool>,
    equals: BTreeMap<(usize, String), String>,
    not_equals: BTreeMap<(usize, String), BTreeSet<String>>,
}

impl Clause {
    fn overlaps(&self, other: &Self) -> bool {
        self.on & other.off == 0
            && other.on & self.off == 0
            && self
                .local
                .iter()
                .all(|(name, value)| other.local.get(name).is_none_or(|other| value == other))
            && self
                .equals
                .iter()
                .all(|(name, value)| other.equals.get(name).is_none_or(|other| value == other))
            && self.equals.iter().all(|(name, value)| {
                other
                    .not_equals
                    .get(name)
                    .is_none_or(|excluded| !excluded.contains(value))
            })
            && other.equals.iter().all(|(name, value)| {
                self.not_equals
                    .get(name)
                    .is_none_or(|excluded| !excluded.contains(value))
            })
    }

    fn subsumes(&self, target: &Self) -> bool {
        self.on & !target.on == 0
            && self.off & !target.off == 0
            && self
                .local
                .iter()
                .all(|(name, value)| target.local.get(name) == Some(value))
            && self
                .equals
                .iter()
                .all(|(name, value)| target.equals.get(name) == Some(value))
            && self.not_equals.iter().all(|(name, excluded)| {
                excluded.iter().all(|value| {
                    target
                        .not_equals
                        .get(name)
                        .is_some_and(|values| values.contains(value))
                        || target.equals.get(name).is_some_and(|other| other != value)
                })
            })
    }

    fn merge(&self, other: &Self) -> Self {
        let mut clause = self.clone();
        clause.on |= other.on;
        clause.off |= other.off;
        clause.host_input |= other.host_input;
        clause.local.extend(other.local.clone());
        clause.equals.extend(other.equals.clone());
        for (name, excluded) in &other.not_equals {
            clause
                .not_equals
                .entry(name.clone())
                .or_default()
                .extend(excluded.iter().cloned());
        }
        clause
    }
}

#[derive(Clone)]
pub(in crate::typecheck::structure::lints) struct Guard(Vec<Clause>);

impl Default for Guard {
    fn default() -> Self {
        Self(vec![Clause::default()])
    }
}

fn discrete_value(expr: &Expr) -> Option<String> {
    let expr = ungroup(expr.clone())?;
    if let Some(name) = dot(&expr) {
        return Some(format!(".{name}"));
    }
    if let Some(token) = literal(&expr) {
        return match token.kind() {
            K::String | K::Raw => Some(format!(
                "s:{}",
                fret_syntax::decode_string_literal(token.text())?
            )),
            K::NumCandidate => Some(format!("l:{}", token.text())),
            _ if matches!(token.text(), "true" | "false" | "null") => {
                Some(format!("l:{}", token.text()))
            }
            _ => None,
        };
    }
    None
}

fn canonical_expr(node: &SyntaxNode) -> String {
    let mut key = String::new();
    append_tokens(node, &mut key);
    key
}

impl Guard {
    pub(in crate::typecheck::structure::lints) fn constant(value: bool) -> Self {
        if value {
            Self::default()
        } else {
            Self(Vec::new())
        }
    }

    pub(in crate::typecheck::structure::lints) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::typecheck::structure::lints) fn is_unconditional(&self) -> bool {
        self.0.iter().any(|clause| {
            clause.on == 0
                && clause.off == 0
                && clause.local.is_empty()
                && clause.equals.is_empty()
                && clause.not_equals.is_empty()
        })
    }

    pub(in crate::typecheck::structure::lints) fn bit(bit: u16) -> Self {
        Self(vec![Clause {
            on: bit,
            ..Clause::default()
        }])
    }

    pub(in crate::typecheck::structure::lints) fn equal(
        scope: usize,
        key: String,
        value: String,
    ) -> Self {
        let mut clause = Clause::default();
        clause.equals.insert((scope, key), value);
        Self(vec![clause])
    }

    pub(in crate::typecheck::structure::lints) fn and(&self, other: &Self) -> Option<Self> {
        let mut clauses = Vec::new();
        for left in &self.0 {
            for right in &other.0 {
                if left.overlaps(right) {
                    if clauses.len() == MAX_CLAUSES {
                        return None;
                    }
                    clauses.push(left.merge(right));
                }
            }
        }
        Some(Self(clauses))
    }

    fn or(mut self, other: Self) -> Option<Self> {
        if self.0.len() + other.0.len() > MAX_CLAUSES {
            return None;
        }
        self.0.extend(other.0);
        Some(self)
    }

    pub(in crate::typecheck::structure::lints) fn from_condition(
        value: Expr,
        bindings: &skins::Bindings,
        scope: usize,
        invert: bool,
    ) -> Option<Self> {
        let value = ungroup(value)?;
        if let Some(value) = bindings.guard(value.clone(), &|_| None) {
            return Some(Self::constant(value != invert));
        }
        if let Some(token) = literal(&value) {
            match token.text() {
                "true" => return Some(Self::constant(!invert)),
                "false" => return Some(Self::constant(invert)),
                _ => {}
            }
        }
        if let Expr::Prefix(prefix) = &value
            && prefix.operator()?.kind() == K::Bang
        {
            return Self::from_condition(prefix.operand()?, bindings, scope, !invert);
        }
        if let Expr::Binary(binary) = &value {
            let op = binary.operator()?.kind();
            if matches!(op, K::And | K::Or) {
                let mut operands = binary.operands();
                let left = Self::from_condition(operands.next()?, bindings, scope, invert)?;
                let right = Self::from_condition(operands.next()?, bindings, scope, invert)?;
                return if (op == K::And) != invert {
                    left.and(&right)
                } else {
                    left.or(right)
                };
            }
            if matches!(op, K::EqEq | K::NotEq) {
                let mut operands = binary.operands();
                if let (Some(left), Some(right)) = (operands.next(), operands.next()) {
                    let is_eq = (op == K::EqEq) != invert;
                    let pair = match (discrete_value(&left), discrete_value(&right)) {
                        (None, Some(val)) => Some((canonical_expr(left.syntax()), val)),
                        (Some(val), None) => Some((canonical_expr(right.syntax()), val)),
                        (Some(a), Some(b)) => return Some(Self::constant((a == b) == is_eq)),
                        (None, None) => None,
                    };
                    if let Some((subject, val)) = pair {
                        let mut clause = Clause::default();
                        if is_eq {
                            clause.equals.insert((scope, subject), val);
                        } else {
                            clause
                                .not_equals
                                .entry((scope, subject))
                                .or_default()
                                .insert(val);
                        }
                        return Some(Self(vec![clause]));
                    }
                }
            }
        }
        let mut clause = Clause::default();
        let bit = match dot(&value).as_deref() {
            Some("high_contrast") => CONTRAST,
            _ if matches!(value, Expr::Token(_))
                && value.syntax().text().trim() == "$env.prefers_high_contrast" =>
            {
                CONTRAST
            }
            Some(state) => PSEUDO_STATES
                .iter()
                .position(|&name| name == state)
                .map_or(0, |index| 1 << index),
            None => 0,
        };
        if bit == 0 {
            // Pseudo-states belong to the styled node. Only lexical bindings are skin-local.
            let scope = if dot(&value).is_some() { 0 } else { scope };
            clause
                .local
                .insert((scope, canonical_expr(value.syntax())), !invert);
        } else if invert {
            clause.off = bit;
        } else {
            clause.on = bit;
        }
        Some(Self(vec![clause]))
    }

    pub(in crate::typecheck::structure::lints) fn requires(&self, any: u16) -> bool {
        !self.0.is_empty() && self.0.iter().all(|clause| clause.on & any != 0)
    }

    pub(super) fn has_visual_state(&self) -> bool {
        self.0.iter().any(|clause| clause.on & !CONTRAST != 0)
    }

    pub(super) fn response(&self) -> bool {
        self.0
            .iter()
            .any(|clause| clause.on | clause.off != 0 || clause.host_input)
    }

    pub(in crate::typecheck::structure::lints) fn overlaps(&self, other: &Self) -> bool {
        self.0
            .iter()
            .any(|left| other.0.iter().any(|right| left.overlaps(right)))
    }

    pub(in crate::typecheck::structure::lints) fn is_covered_by(&self, covering: &[Self]) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let cover_clauses: Vec<&Clause> =
            covering.iter().flat_map(|guard| guard.0.iter()).collect();
        if cover_clauses.is_empty() {
            return false;
        }
        self.0
            .iter()
            .all(|clause| clause_covered(clause, &cover_clauses, 0))
    }

    pub(super) fn overridden_selection(&self, later: &Self) -> Option<&'static str> {
        self.0.iter().find_map(|before| {
            later.0.iter().find_map(|after| {
                if !before.overlaps(after) {
                    return None;
                }
                match before.on & !after.on & (SELECTED | CHECKED) {
                    bits if bits & SELECTED != 0 => Some("selected"),
                    CHECKED => Some("checked"),
                    _ => None,
                }
            })
        })
    }
}

fn clause_covered(target: &Clause, covering: &[&Clause], depth: usize) -> bool {
    let mut split_bit: Option<u16> = None;
    let mut split_local: Option<(usize, String)> = None;
    for &clause in covering {
        if !clause.overlaps(target) {
            continue;
        }
        if clause.subsumes(target) {
            return true;
        }
        if split_bit.is_none() {
            let unfixed = (clause.on | clause.off) & !(target.on | target.off);
            if unfixed != 0 {
                split_bit = Some(1 << unfixed.trailing_zeros());
            }
        }
        if split_bit.is_none() && split_local.is_none() {
            split_local = clause
                .local
                .keys()
                .find(|key| !target.local.contains_key(*key))
                .cloned();
        }
    }
    if depth >= MAX_COVER_DEPTH {
        return false;
    }
    if let Some(bit) = split_bit {
        let mut on = target.clone();
        on.on |= bit;
        let mut off = target.clone();
        off.off |= bit;
        return clause_covered(&on, covering, depth + 1)
            && clause_covered(&off, covering, depth + 1);
    }
    if let Some(key) = split_local {
        let mut yes = target.clone();
        yes.local.insert(key.clone(), true);
        let mut no = target.clone();
        no.local.insert(key, false);
        return clause_covered(&yes, covering, depth + 1)
            && clause_covered(&no, covering, depth + 1);
    }
    false
}

fn append_tokens(node: &SyntaxNode, output: &mut String) {
    use fret_syntax::SyntaxElement;

    for child in node.children_with_tokens() {
        match child {
            SyntaxElement::Node(node) => append_tokens(&node, output),
            SyntaxElement::Token(token) if !token.kind().is_trivia() => {
                output.push_str(token.text());
                output.push('\0');
            }
            SyntaxElement::Token(_) => {}
        }
    }
}

fn reads_host_input(value: &Expr) -> bool {
    value
        .syntax()
        .descendants()
        .filter_map(Expr::cast)
        .any(|expr| match expr {
            Expr::Token(query) => query
                .path()
                .and_then(|path| path.head().next())
                .is_some_and(|head| matches!(head.text(), "env" | "view")),
            Expr::Name(reference) => reference
                .name()
                .is_some_and(|name| super::name(name) == "container"),
            Expr::DotEnum(member) => member
                .member()
                .is_some_and(|name| name.text() == "reduced_motion"),
            _ => false,
        })
}

/// Visits present properties in source order, combining nested `when` conditions.
pub(in crate::typecheck::structure::lints) fn properties(
    entries: impl Iterator<Item = SyntaxNode>,
    guard: &Guard,
    bindings: &skins::Bindings,
    scope: usize,
    visit: &mut impl FnMut(ast::Property, &Guard),
) {
    for entry in entries {
        if let Some(when) = ast::WhenBlock::cast(entry.clone()) {
            if let Some(value) = when.condition()
                && let Some(condition) =
                    Guard::from_condition(value.clone(), bindings, scope, false)
                && let Some(mut next) = guard.and(&condition)
                && !next.is_empty()
            {
                // Host preferences and container queries also run in the response pass.
                if !next.response() && reads_host_input(&value) {
                    for clause in &mut next.0 {
                        clause.host_input = true;
                    }
                }
                properties(when.syntax().children(), &next, bindings, scope, visit);
            }
        } else if let Some(property) = ast::Property::cast(entry) {
            visit(property, guard);
        }
    }
}
