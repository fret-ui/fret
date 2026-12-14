use std::collections::BTreeMap;

use super::super::{AstNode, Expr, K, SyntaxNode, ast, dot, skins, ungroup};

pub(super) const HOVER: u8 = 1 << 0;
pub(super) const SELECTED: u8 = 1 << 1;
pub(super) const CHECKED: u8 = 1 << 2;
pub(super) const DISABLED: u8 = 1 << 3;
pub(super) const RTL: u8 = 1 << 4;
pub(super) const CONTRAST: u8 = 1 << 5;

// Each clause is a conjunction. Separate clauses retain alternatives such as
// `.selected || .checked`, which both describe a selected visual treatment.
const MAX_CLAUSES: usize = 64;

#[derive(Clone, Default)]
struct Clause {
    on: u8,
    off: u8,
    // Skin parameters and inline bindings of the same name have separate scopes.
    local: BTreeMap<(usize, String), bool>,
}

impl Clause {
    fn overlaps(&self, other: &Self) -> bool {
        self.on & other.off == 0
            && other.on & self.off == 0
            && self
                .local
                .iter()
                .all(|(name, value)| other.local.get(name).is_none_or(|other| value == other))
    }
}

#[derive(Clone)]
pub(in crate::typecheck::structure::lints) struct Guard(Vec<Clause>);

impl Default for Guard {
    fn default() -> Self {
        Self(vec![Clause::default()])
    }
}

impl Guard {
    fn constant(value: bool) -> Self {
        if value {
            Self::default()
        } else {
            Self(Vec::new())
        }
    }

    fn and(&self, other: &Self) -> Option<Self> {
        let mut clauses = Vec::new();
        for left in &self.0 {
            for right in &other.0 {
                if left.overlaps(right) {
                    if clauses.len() == MAX_CLAUSES {
                        return None;
                    }
                    let mut clause = left.clone();
                    clause.on |= right.on;
                    clause.off |= right.off;
                    clause.local.extend(right.local.clone());
                    clauses.push(clause);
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

    fn condition(
        value: Expr,
        bindings: &skins::Bindings,
        scope: usize,
        invert: bool,
    ) -> Option<Self> {
        let value = ungroup(value)?;
        if let Some(value) = bindings.guard(value.clone(), &|_| None) {
            return Some(Self::constant(value != invert));
        }
        if let Expr::Prefix(prefix) = &value
            && prefix.operator()?.kind() == K::Bang
        {
            return Self::condition(prefix.operand()?, bindings, scope, !invert);
        }
        if let Expr::Binary(binary) = &value
            && let op @ (K::And | K::Or) = binary.operator()?.kind()
        {
            let mut operands = binary.operands();
            let left = Self::condition(operands.next()?, bindings, scope, invert)?;
            let right = Self::condition(operands.next()?, bindings, scope, invert)?;
            return if (op == K::And) != invert {
                left.and(&right)
            } else {
                left.or(right)
            };
        }
        let mut clause = Clause::default();
        let bit = match dot(&value).as_deref() {
            Some("hover") => HOVER,
            Some("selected") => SELECTED,
            Some("checked") => CHECKED,
            Some("disabled") => DISABLED,
            Some("rtl") => RTL,
            Some("high_contrast") => CONTRAST,
            _ if matches!(value, Expr::Token(_))
                && value.syntax().text().trim() == "$env.prefers_high_contrast" =>
            {
                CONTRAST
            }
            _ => 0,
        };
        if bit == 0 {
            let mut key = String::new();
            append_tokens(value.syntax(), &mut key);
            clause.local.insert((scope, key), !invert);
        } else if invert {
            clause.off = bit;
        } else {
            clause.on = bit;
        }
        Some(Self(vec![clause]))
    }

    pub(super) fn requires(&self, any: u8) -> bool {
        !self.0.is_empty() && self.0.iter().all(|clause| clause.on & any != 0)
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
            if let Some(condition) = when
                .condition()
                .and_then(|value| Guard::condition(value, bindings, scope, false))
                && let Some(next) = guard.and(&condition)
                && !next.0.is_empty()
            {
                properties(when.syntax().children(), &next, bindings, scope, visit);
            }
        } else if let Some(property) = ast::Property::cast(entry) {
            visit(property, guard);
        }
    }
}
