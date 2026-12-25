//! Resolve statically selected skin layers and their discrete arguments.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{collections::BTreeMap, rc::Rc};

use crate::typecheck::expr::PSEUDO_STATES;

use super::{AstNode, Expr, K, Source, SyntaxNode, ast, key, literal, name, ungroup};

#[derive(Clone, PartialEq, Eq)]
enum Value {
    Bool(bool),
    Case(String),
    Null,
}

impl Value {
    fn literal(text: &str) -> Option<Self> {
        match text {
            "true" => Some(Self::Bool(true)),
            "false" => Some(Self::Bool(false)),
            "null" => Some(Self::Null),
            _ => None,
        }
    }

    fn matches(&self, pattern: ast::Pattern) -> bool {
        pattern.cases().any(|case| {
            case.binder().is_some()
                || case
                    .literal()
                    .and_then(|token| Self::literal(token.text()))
                    .as_ref()
                    == Some(self)
                || matches!(self, Self::Case(member) if case.dot_case()
                .and_then(|case| case.member())
                .is_some_and(|token| token.text() == member)
                || case.variant().is_some_and(|variant| {
                    variant.syntax().text().trim().rsplit("::").next() == Some(member)
                }))
        })
    }
}

#[derive(Clone, Default)]
pub(super) struct Bindings {
    values: BTreeMap<String, Option<Value>>,
    /// Raw expression bindings `(declaring_module, expr)` for length/color parameter evaluation.
    raw_exprs: BTreeMap<String, (usize, Expr)>,
    /// Unknown parameter/`let` bindings forwarded from an outer `(scope_id, name, negated)`.
    aliases: BTreeMap<String, (usize, String, bool)>,
    scope_id: usize,
}

impl Bindings {
    pub(super) fn scope_id(&self) -> usize {
        self.scope_id
    }

    pub(super) fn raw_expr(&self, ident: &str) -> Option<(usize, &Expr)> {
        self.raw_exprs
            .get(ident)
            .map(|(module, expr)| (*module, expr))
    }

    pub(super) fn resolve_alias(&self, ident: &str) -> (usize, String, bool) {
        self.aliases
            .get(ident)
            .cloned()
            .unwrap_or_else(|| (self.scope_id, ident.to_owned(), false))
    }

    pub(super) fn literal_text(&self, ident: &str) -> Option<String> {
        match self.values.get(ident)?.as_ref()? {
            Value::Bool(true) => Some("true".to_owned()),
            Value::Bool(false) => Some("false".to_owned()),
            Value::Case(case) => Some(format!(".{case}")),
            Value::Null => Some("null".to_owned()),
        }
    }

    pub(super) fn guard(&self, expr: Expr, pseudo: &impl Fn(u16) -> Option<bool>) -> Option<bool> {
        if self.values.is_empty()
            && let Some(value) = super::super::evaluate_when(expr.clone(), pseudo)
        {
            return Some(value);
        }
        match self.value(expr, pseudo, false)? {
            Value::Bool(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn ternary_branches(
        &self,
        expression: &ast::TernaryExpr,
    ) -> impl Iterator<Item = Expr> {
        let mut operands = expression.operands();
        let known = operands.next().and_then(|test| self.guard(test, &|_| None));
        operands.enumerate().filter_map(move |(index, value)| {
            known
                .is_none_or(|test| index == usize::from(!test))
                .then_some(value)
        })
    }

    pub(super) fn match_branches(&self, expression: &ast::MatchExpr) -> impl Iterator<Item = Expr> {
        let scrutinee = expression
            .scrutinee()
            .and_then(|value| self.value(value, &|_| None, true));
        let mut matched = false;
        expression.arms().filter_map(move |arm| {
            if matched {
                return None;
            }
            if let Some(value) = &scrutinee {
                matched = arm.pattern().is_some_and(|pattern| value.matches(pattern));
                if !matched {
                    return None;
                }
            }
            arm.value()
        })
    }

    fn value(
        &self,
        expr: Expr,
        pseudo: &impl Fn(u16) -> Option<bool>,
        enum_case: bool,
    ) -> Option<Value> {
        match ungroup(expr)? {
            Expr::Literal(value) => Value::literal(value.value()?.text()),
            Expr::DotEnum(value) => {
                let member = value.member()?;
                if !enum_case
                    && let Some(index) =
                        PSEUDO_STATES.iter().position(|name| *name == member.text())
                {
                    return pseudo(1 << index).map(Value::Bool);
                }
                Some(Value::Case(member.text().to_owned()))
            }
            Expr::Name(value) => {
                let name = name(value.name()?);
                if let Some(value) = self.values.get(&name) {
                    return value.clone();
                }
                let (_, case) = name.rsplit_once("::")?;
                Some(Value::Case(case.to_owned()))
            }
            Expr::Prefix(value) if value.operator()?.kind() == K::Bang => {
                Some(Value::Bool(!self.guard(value.operand()?, pseudo)?))
            }
            Expr::Binary(value) => {
                let mut operands = value.operands();
                let left = operands.next()?;
                let right = operands.next()?;
                let operator = value.operator()?.kind();
                let result = match operator {
                    K::And | K::Or => {
                        let left = self.guard(left, pseudo);
                        let right = self.guard(right, pseudo);
                        match (operator, left, right) {
                            (K::And, Some(false), _) | (K::And, _, Some(false)) => false,
                            (K::Or, Some(true), _) | (K::Or, _, Some(true)) => true,
                            (K::And, _, _) => left? && right?,
                            (K::Or, _, _) => left? || right?,
                            _ => return None,
                        }
                    }
                    K::EqEq | K::NotEq => {
                        let mut a = self.value(left.clone(), pseudo, false);
                        let mut b = self.value(right.clone(), pseudo, false);
                        // A dot member compared to a discrete enum parameter denotes
                        // an enum case, even if it shares a pseudo-state spelling.
                        if matches!(a, Some(Value::Case(_))) {
                            b = self.value(right, pseudo, true);
                        } else if matches!(b, Some(Value::Case(_))) {
                            a = self.value(left, pseudo, true);
                        }
                        (a? == b?) == (operator == K::EqEq)
                    }
                    K::Coalesce => {
                        return match self.value(left, pseudo, enum_case)? {
                            Value::Null => self.value(right, pseudo, enum_case),
                            value => Some(value),
                        };
                    }
                    _ => return None,
                };
                Some(Value::Bool(result))
            }
            Expr::Ternary(value) => {
                let mut operands = value.operands();
                let index = usize::from(!self.guard(operands.next()?, pseudo)?);
                self.value(operands.nth(index)?, pseudo, enum_case)
            }
            _ => None,
        }
    }

    fn set(&mut self, key: String, module: usize, expr: Option<Expr>, outer: &Self) {
        let resolved = expr
            .as_ref()
            .and_then(|value| outer.value(value.clone(), &|_| None, true));
        self.aliases.remove(&key);
        self.raw_exprs.remove(&key);
        if let Some(expr_val) = expr.as_ref() {
            if let Some(Expr::Name(ident)) = ungroup(expr_val.clone())
                && let Some(ident_tok) = ident.name()
                && let Some((outer_mod, outer_expr)) = outer.raw_expr(&name(ident_tok))
            {
                self.raw_exprs
                    .insert(key.clone(), (outer_mod, outer_expr.clone()));
            } else {
                self.raw_exprs
                    .insert(key.clone(), (module, expr_val.clone()));
            }
        }
        if resolved.is_none()
            && let Some(expr) = expr
            && let Some(alias) = outer.extract_alias(expr, false, 0)
        {
            self.aliases.insert(key.clone(), alias);
        }
        self.values.insert(key, resolved);
    }

    fn extract_alias(
        &self,
        expr: Expr,
        negated: bool,
        depth: usize,
    ) -> Option<(usize, String, bool)> {
        if depth >= 8 {
            return None;
        }
        match ungroup(expr)? {
            Expr::Prefix(prefix) if prefix.operator()?.kind() == K::Bang => {
                self.extract_alias(prefix.operand()?, !negated, depth + 1)
            }
            Expr::Name(ident) => {
                let text = name(ident.name()?);
                if text.contains("::") {
                    return None;
                }
                let (scope, target, inner_neg) = self.resolve_alias(&text);
                Some((scope, target, negated ^ inner_neg))
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Item<'a> {
    pub(super) source: Source<'a>,
    pub(super) syntax: Option<SyntaxNode>,
    pub(super) bindings: Rc<Bindings>,
    pub(super) public: bool,
}

// None is the null selector, which contributes no layer and admits a ?? fallback.
type Choice<'a> = Option<Vec<Item<'a>>>;

pub(super) fn variants(source: Source<'_>, expression: Expr) -> Vec<Vec<Item<'_>>> {
    let mut next_scope = 1;
    variants_with_scope(source, expression, &mut next_scope)
}

pub(super) fn variants_with_scope<'a>(
    source: Source<'a>,
    expression: Expr,
    next_scope: &mut usize,
) -> Vec<Vec<Item<'a>>> {
    let mut resolver = Resolver {
        remaining: 4096,
        next_scope: *next_scope,
    };
    let result = match resolver.choices(source, expression, 0) {
        Some(choices) => choices.into_iter().map(Option::unwrap_or_default).collect(),
        None => vec![vec![Item {
            source,
            syntax: None,
            bindings: Rc::default(),
            public: false,
        }]],
    };
    *next_scope = resolver.next_scope;
    result
}

pub(super) fn declaration<'a>(source: Source<'a>, skin: &ast::Skin) -> Vec<Item<'a>> {
    // Exported skins can be invoked with any valid parameter values.
    let bindings = Bindings {
        values: skin
            .parameters()
            .filter_map(|param| Some((name(param.name()?), None)))
            .collect(),
        raw_exprs: BTreeMap::new(),
        aliases: BTreeMap::new(),
        scope_id: 1,
    };
    let mut items = Vec::new();
    let _ = Resolver {
        remaining: 4096,
        next_scope: 2,
    }
    .body(source, skin, bindings, true, 0, &mut items);
    items
}

struct Resolver {
    remaining: usize,
    next_scope: usize,
}

impl Resolver {
    fn step(&mut self, depth: usize) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        (depth < 64).then_some(())
    }

    fn choices<'a>(
        &mut self,
        source: Source<'a>,
        expr: Expr,
        depth: usize,
    ) -> Option<Vec<Choice<'a>>> {
        self.step(depth)?;
        let depth = depth + 1;
        let mut items = Vec::new();
        match ungroup(expr)? {
            Expr::Name(skin) => {
                self.skin(
                    source,
                    &name(skin.name()?),
                    [],
                    &Bindings::default(),
                    depth,
                    &mut items,
                )?;
            }
            Expr::Call(skin) => {
                self.skin(
                    source,
                    &name(skin.name()?),
                    skin.arguments(),
                    &Bindings::default(),
                    depth,
                    &mut items,
                )?;
            }
            Expr::Literal(value) if value.value().is_some_and(|token| token.text() == "null") => {
                return Some(vec![None]);
            }
            Expr::List(list) => {
                let mut stacks = vec![Vec::new()];
                for entry in list.items() {
                    let ast::ListItem::Value(value) = entry else {
                        return None;
                    };
                    let choices = self.choices(source, value, depth)?;
                    let count = stacks.len().checked_mul(choices.len())?;
                    if count > 64 {
                        return None;
                    }
                    stacks = stacks
                        .into_iter()
                        .flat_map(|stack| {
                            choices.iter().map(move |choice| {
                                let mut stack = stack.clone();
                                stack.extend(choice.iter().flatten().cloned());
                                stack
                            })
                        })
                        .collect();
                }
                return Some(stacks.into_iter().map(Some).collect());
            }
            Expr::Ternary(conditional) => {
                return self.alternatives(
                    source,
                    Bindings::default().ternary_branches(&conditional),
                    depth,
                );
            }
            Expr::Match(value) => {
                return self.alternatives(
                    source,
                    Bindings::default().match_branches(&value),
                    depth,
                );
            }
            Expr::Binary(value) if value.operator()?.kind() == K::Coalesce => {
                let mut operands = value.operands();
                let mut choices = self.choices(source, operands.next()?, depth)?;
                if choices.iter().any(Option::is_none) {
                    choices.retain(Option::is_some);
                    choices.extend(self.choices(source, operands.next()?, depth)?);
                }
                return Some(choices);
            }
            _ => return None,
        }
        Some(vec![Some(items)])
    }

    fn alternatives<'a>(
        &mut self,
        source: Source<'a>,
        expressions: impl Iterator<Item = Expr>,
        depth: usize,
    ) -> Option<Vec<Choice<'a>>> {
        let mut choices = Vec::new();
        for expression in expressions {
            choices.extend(self.choices(source, expression, depth)?);
            if choices.len() > 64 {
                return None;
            }
        }
        Some(choices)
    }

    fn skin<'a>(
        &mut self,
        source: Source<'a>,
        name_hint: &str,
        arguments: impl IntoIterator<Item = ast::Arg>,
        outer: &Bindings,
        depth: usize,
        items: &mut Vec<Item<'a>>,
    ) -> Option<()> {
        self.step(depth)?;
        let (origin, definition) = source.resolve(name_hint)?;
        let skin = ast::Skin::cast(definition.clone())?;
        let params = skin
            .parameters()
            .filter_map(|param| Some((name(param.name()?), param.default_value())))
            .collect::<Vec<_>>();
        let scope_id = self.next_scope;
        self.next_scope = self.next_scope.saturating_add(1);
        let mut bindings = Bindings {
            values: BTreeMap::new(),
            raw_exprs: BTreeMap::new(),
            aliases: BTreeMap::new(),
            scope_id,
        };
        for (parameter, default) in &params {
            bindings.set(
                parameter.clone(),
                origin.module,
                default.clone(),
                &Bindings::default(),
            );
        }
        for (index, argument) in arguments.into_iter().enumerate() {
            let parameter =
                key(argument.key()).or_else(|| params.get(index).map(|(name, _)| name.clone()))?;
            bindings.set(parameter, source.module, argument.value(), outer);
        }
        let public = skin
            .visibility()
            .is_some_and(|visibility| !visibility.is_package());
        self.body(origin, &skin, bindings, public, depth + 1, items)
    }

    fn body<'a>(
        &mut self,
        source: Source<'a>,
        skin: &ast::Skin,
        bindings: Bindings,
        public: bool,
        depth: usize,
        items: &mut Vec<Item<'a>>,
    ) -> Option<()> {
        let mut bindings = Rc::new(bindings);
        for entry in skin.body()?.items() {
            self.step(depth)?;
            let syntax = entry.syntax().clone();
            if let Some(spread) = ast::SkinSpread::cast(syntax.clone()) {
                let start = items.len();
                self.skin(
                    source,
                    &name(spread.name()?),
                    spread.arguments(),
                    &bindings,
                    depth + 1,
                    items,
                )?;
                if public {
                    for item in &mut items[start..] {
                        item.public = true;
                    }
                }
            } else if let Some(binding) = ast::Let::cast(syntax.clone()) {
                if let Some(binder) = binding
                    .pattern()
                    .and_then(|pattern| pattern.binder())
                    .and_then(|binder| binder.identifier())
                {
                    let previous = bindings.clone();
                    Rc::make_mut(&mut bindings).set(
                        binder.text().to_owned(),
                        source.module,
                        binding.expression(),
                        &previous,
                    );
                }
            } else {
                items.push(Item {
                    source,
                    syntax: Some(syntax),
                    bindings: bindings.clone(),
                    public,
                });
            }
        }
        Some(())
    }
}

pub(super) fn null(value: &Expr) -> bool {
    literal(value).is_some_and(|token| token.text() == "null")
}
