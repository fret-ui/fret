use std::collections::{BTreeMap, BTreeSet};

use crate::typecheck::expr::PSEUDO_STATES;

use super::super::{AstNode, Expr, K, SyntaxNode, ast, dot, literal, skins, ungroup};

// Use the same bit positions as PSEUDO_STATES and skins::Bindings.
pub(super) const HOVER: u16 = 1 << 0;
pub(super) const PRESSED: u16 = 1 << 1;
pub(super) const FOCUSED: u16 = 1 << 2;
pub(super) const FOCUS_VISIBLE: u16 = 1 << 3;
pub(super) const DISABLED: u16 = 1 << 4;
pub(in crate::typecheck::structure::lints) const RTL: u16 = 1 << 6;
pub(super) const SELECTED: u16 = 1 << 7;
pub(super) const CHECKED: u16 = 1 << 8;
pub(super) const INVALID: u16 = 1 << 14;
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

#[derive(Clone, PartialEq, Eq)]
enum Atom {
    Bit(u16),
    Local(usize, String),
    Equal(usize, String, String),
}

impl Clause {
    fn negate(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for bit_idx in 0..16 {
            let bit = 1_u16 << bit_idx;
            if self.on & bit != 0 {
                out.push(Self {
                    off: bit,
                    ..Self::default()
                });
            }
            if self.off & bit != 0 {
                out.push(Self {
                    on: bit,
                    ..Self::default()
                });
            }
        }
        for (key, &value) in &self.local {
            let mut clause = Self::default();
            clause.local.insert(key.clone(), !value);
            out.push(clause);
        }
        for (key, value) in &self.equals {
            let mut clause = Self::default();
            clause
                .not_equals
                .entry(key.clone())
                .or_default()
                .insert(value.clone());
            out.push(clause);
        }
        for (key, values) in &self.not_equals {
            for value in values {
                let mut clause = Self::default();
                clause.equals.insert(key.clone(), value.clone());
                out.push(clause);
            }
        }
        out
    }

    fn shared_atoms(&self, other: &Self) -> Vec<Atom> {
        let mut atoms = Vec::new();
        let bits = (self.on & other.on) | (self.off & other.off);
        for bit_idx in 0..16 {
            let bit = 1_u16 << bit_idx;
            if bits & bit != 0 {
                atoms.push(Atom::Bit(bit));
            }
        }
        for (key, value) in &self.local {
            if other.local.get(key) == Some(value) {
                atoms.push(Atom::Local(key.0, key.1.clone()));
            }
        }
        for (key, value) in &self.equals {
            if other.equals.get(key) == Some(value) || other.not_equals.contains_key(key) {
                atoms.push(Atom::Equal(key.0, key.1.clone(), value.clone()));
            }
        }
        for (key, value) in &other.equals {
            if self.not_equals.contains_key(key) {
                atoms.push(Atom::Equal(key.0, key.1.clone(), value.clone()));
            }
        }
        atoms
    }

    fn flip(&self, atom: &Atom) -> Option<Self> {
        let mut next = self.clone();
        match atom {
            Atom::Bit(bit) => {
                if next.on & bit != 0 {
                    next.on &= !bit;
                    next.off |= bit;
                    Some(next)
                } else if next.off & bit != 0 {
                    next.off &= !bit;
                    next.on |= bit;
                    Some(next)
                } else {
                    None
                }
            }
            Atom::Local(scope, name) => {
                let value = next.local.get_mut(&(*scope, name.clone()))?;
                *value = !*value;
                Some(next)
            }
            Atom::Equal(scope, name, value) => {
                let key = (*scope, name.clone());
                if next.equals.get(&key) != Some(value) {
                    return None;
                }
                next.equals.remove(&key);
                next.not_equals
                    .entry(key)
                    .or_default()
                    .insert(value.clone());
                Some(next)
            }
        }
    }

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
            if clause.equals.contains_key(name) {
                continue;
            }
            clause
                .not_equals
                .entry(name.clone())
                .or_default()
                .extend(excluded.iter().cloned());
        }
        clause
            .not_equals
            .retain(|name, _| !clause.equals.contains_key(name));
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

fn resolve_subject(expr: &Expr, bindings: &skins::Bindings, scope: usize) -> (usize, String, bool) {
    if let Some(Expr::Name(ident)) = ungroup(expr.clone())
        && let Some(ident) = ident.name()
    {
        let text = super::name(ident);
        if !text.contains("::") {
            let (target_scope, target_name, neg) = bindings.resolve_alias(&text);
            return (target_scope, format!("{target_name}\0"), neg);
        }
    }
    (scope, canonical_expr(expr.syntax()), false)
}

fn pattern_discrete_values(pattern: &ast::Pattern) -> Option<Vec<String>> {
    let mut values = Vec::new();
    for case in pattern.cases() {
        if case.binder().is_some() || case.tuple().is_some() {
            return None;
        }
        if let Some(dot_case) = case.dot_case() {
            if dot_case.arguments().next().is_some() {
                return None;
            }
            let member = dot_case.member()?;
            values.push(format!(".{}", member.text()));
        } else if let Some(variant) = case.variant() {
            let member = variant.syntax().text().trim().rsplit("::").next()?;
            values.push(format!(".{member}"));
        } else {
            let token = case.literal()?;
            let val = match token.kind() {
                K::String | K::Raw => {
                    format!("s:{}", fret_syntax::decode_string_literal(token.text())?)
                }
                K::NumCandidate => format!("l:{}", token.text()),
                _ if matches!(token.text(), "true" | "false" | "null") => {
                    format!("l:{}", token.text())
                }
                _ => return None,
            };
            values.push(val);
        }
    }
    (!values.is_empty()).then_some(values)
}

fn pattern_is_wildcard(pattern: &ast::Pattern) -> bool {
    pattern.cases().any(|case| case.binder().is_some())
}

pub(super) fn branch_guards(
    cond: &Expr,
    bindings: &skins::Bindings,
    scope: usize,
    site_start: u32,
) -> (Guard, Guard) {
    match (
        Guard::from_condition(cond.clone(), bindings, scope, false),
        Guard::from_condition(cond.clone(), bindings, scope, true),
    ) {
        (Some(yes), Some(no)) => (yes, no),
        _ => {
            let tag = format!("__cond_{site_start}\0");
            (
                Guard::equal(scope, tag.clone(), "then".to_owned()),
                Guard::equal(scope, tag, "else".to_owned()),
            )
        }
    }
}

pub(super) fn match_arm_guards(
    expression: &ast::MatchExpr,
    base: &Guard,
    bindings: &skins::Bindings,
    scope: usize,
) -> Vec<(Guard, Expr)> {
    let arms: Vec<_> = expression.arms().collect();
    if arms.is_empty() {
        return Vec::new();
    }
    let scrutinee = expression.scrutinee();
    let subject = scrutinee.as_ref().and_then(|expr| {
        let (s, key, neg) = resolve_subject(expr, bindings, scope);
        (!neg).then_some((s, key))
    });
    let tag = format!("__match_{}\0", expression.syntax().range().start);
    let mut remaining = base.clone();
    let mut out = Vec::new();
    let last_idx = arms.len() - 1;
    for (idx, arm) in arms.into_iter().enumerate() {
        if remaining.is_empty() {
            break;
        }
        let Some(value) = arm.value() else {
            continue;
        };
        let is_last = idx == last_idx;
        let wildcard = arm.pattern().is_none_or(|pat| pattern_is_wildcard(&pat));
        if wildcard || is_last {
            // Fret match expressions are exhaustive, so the final arm covers all remaining states.
            out.push((remaining, value));
            break;
        }
        let pattern = arm.pattern();
        if let (Some((subj_scope, subj_key)), Some(pat)) = (&subject, &pattern)
            && let Some(vals) = pattern_discrete_values(pat)
        {
            let built = vals.into_iter().try_fold(
                (Guard::constant(false), Guard::default()),
                |(arm_guard, excludes), val| {
                    let eq = Guard::equal(*subj_scope, subj_key.clone(), val.clone());
                    let merged = arm_guard.or(eq)?;
                    let neq = Guard::not_equal(*subj_scope, subj_key.clone(), val);
                    let next_ex = excludes.and(&neq)?;
                    Some((merged, next_ex))
                },
            );
            if let Some((arm_guard, excludes)) = built {
                if let Some(hit) = remaining.and(&arm_guard)
                    && !hit.is_empty()
                {
                    out.push((hit, value));
                }
                remaining = remaining
                    .and(&excludes)
                    .unwrap_or_else(|| Guard::constant(false));
                continue;
            }
        }
        let eq = Guard::equal(scope, tag.clone(), idx.to_string());
        let neq = Guard::not_equal(scope, tag.clone(), idx.to_string());
        if let Some(hit) = remaining.and(&eq)
            && !hit.is_empty()
        {
            out.push((hit, value));
        }
        remaining = remaining
            .and(&neq)
            .unwrap_or_else(|| Guard::constant(false));
    }
    out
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

    pub(super) fn not_equal(scope: usize, key: String, value: String) -> Self {
        let mut clause = Clause::default();
        clause
            .not_equals
            .entry((scope, key))
            .or_default()
            .insert(value);
        Self(vec![clause])
    }

    pub(super) fn not(&self) -> Option<Self> {
        let mut acc = Self::default();
        for clause in &self.0 {
            let negated = Self(clause.negate());
            acc = acc.and(&negated)?;
            if acc.is_empty() {
                break;
            }
        }
        Some(acc)
    }

    pub(super) fn difference(&self, excluded: &[Self]) -> Self {
        let mut acc = self.clone();
        for ex in excluded {
            if acc.is_empty() {
                break;
            }
            if !acc.overlaps(ex) {
                continue;
            }
            let Some(neg) = ex.not() else {
                return if self.is_covered_by(excluded) {
                    Self::constant(false)
                } else {
                    acc
                };
            };
            match acc.and(&neg) {
                Some(next) => acc = next,
                None => {
                    return if self.is_covered_by(excluded) {
                        Self::constant(false)
                    } else {
                        acc
                    };
                }
            }
        }
        acc
    }

    /// For each clause in `win`, flips every atom shared by an overlapping `(self, other)` clause
    /// pair and returns `(win_clause, flipped_clause)` guard pairs.
    pub(super) fn flipped_shared_neighbors(&self, other: &Self, win: &Self) -> Vec<(Self, Self)> {
        let mut atoms = Vec::new();
        for left in &self.0 {
            for right in &other.0 {
                if left.overlaps(right) {
                    for atom in left.shared_atoms(right) {
                        if !atoms.contains(&atom) {
                            atoms.push(atom);
                        }
                    }
                }
            }
        }
        if atoms.is_empty() {
            return Vec::new();
        }
        let mut pairs = Vec::new();
        for clause in &win.0 {
            let current = Self(vec![clause.clone()]);
            for atom in &atoms {
                if let Some(flipped) = clause.flip(atom) {
                    pairs.push((current.clone(), Self(vec![flipped])));
                }
            }
        }
        pairs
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
                        (None, Some(val)) => Some((resolve_subject(&left, bindings, scope), val)),
                        (Some(val), None) => Some((resolve_subject(&right, bindings, scope), val)),
                        (Some(a), Some(b)) => return Some(Self::constant((a == b) == is_eq)),
                        (None, None) => None,
                    };
                    if let Some(((subj_scope, subject, neg), val)) = pair
                        && !neg
                    {
                        let mut clause = Clause::default();
                        if is_eq {
                            clause.equals.insert((subj_scope, subject), val);
                        } else {
                            clause
                                .not_equals
                                .entry((subj_scope, subject))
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
            if dot(&value).is_some() {
                clause
                    .local
                    .insert((0, canonical_expr(value.syntax())), !invert);
            } else {
                let (subj_scope, subject, neg) = resolve_subject(&value, bindings, scope);
                clause.local.insert((subj_scope, subject), !invert ^ neg);
            }
        } else if invert {
            clause.off = bit;
        } else {
            clause.on = bit;
        }
        Some(Self(vec![clause]))
    }

    pub(super) fn contradicts_bool_defaults(&self, defaults: &BTreeMap<String, bool>) -> bool {
        !self.0.is_empty()
            && self.0.iter().all(|clause| {
                clause.local.iter().any(|((scope, name), &required)| {
                    *scope == 0
                        && defaults
                            .get(name.trim_end_matches('\0'))
                            .is_some_and(|&def| def != required)
                })
            })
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

/// Visits direct non-`when` entries in source order, combining nested `when` conditions.
pub(super) fn traverse(
    entries: impl Iterator<Item = SyntaxNode>,
    guard: &Guard,
    bindings: &skins::Bindings,
    scope: usize,
    visit: &mut impl FnMut(SyntaxNode, &Guard),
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
                traverse(when.syntax().children(), &next, bindings, scope, visit);
            }
        } else {
            visit(entry, guard);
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
    traverse(entries, guard, bindings, scope, &mut |entry, guard| {
        if let Some(property) = ast::Property::cast(entry) {
            visit(property, guard);
        }
    });
}
