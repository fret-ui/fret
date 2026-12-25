//! Source bounds for lengths whose token values can vary by theme.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use super::{
    AstNode, Expr, K, LinkedProgram, Source, SyntaxNode, ast, key, measure, name, skins, ungroup,
};
use crate::typecheck::tokens::token_key;

type Measurement = (f64, &'static str);

pub(super) struct LengthTokens<'a> {
    themes: BTreeMap<(usize, u32), Vec<(Source<'a>, ast::Theme)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnitKind {
    Zero,
    Dp,
    Px,
    Rem,
    MixedNonNeg,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct LengthBounds {
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) unit: UnitKind,
}

impl LengthBounds {
    fn from_measurement((num, unit): Measurement) -> Option<Self> {
        let (dp, kind) = match unit {
            "" if num == 0.0 => (0.0, UnitKind::Zero),
            "dp" => (
                num,
                if num == 0.0 {
                    UnitKind::Zero
                } else {
                    UnitKind::Dp
                },
            ),
            "px" => (
                num,
                if num == 0.0 {
                    UnitKind::Zero
                } else {
                    UnitKind::Px
                },
            ),
            "rem" => (
                num * 16.0,
                if num == 0.0 {
                    UnitKind::Zero
                } else {
                    UnitKind::Rem
                },
            ),
            _ => return None,
        };
        Some(Self {
            min: dp,
            max: dp,
            unit: kind,
        })
    }

    fn combine_unit(a: UnitKind, b: UnitKind, both_non_neg: bool) -> Option<UnitKind> {
        use UnitKind::*;
        match (a, b) {
            (Zero, other) | (other, Zero) => Some(other),
            (x, y) if x == y => Some(x),
            (Dp, Px) | (Px, Dp) | (MixedNonNeg, Dp | Px) | (Dp | Px, MixedNonNeg)
                if both_non_neg =>
            {
                Some(MixedNonNeg)
            }
            _ => None,
        }
    }

    fn union(self, other: Self) -> Option<Self> {
        let unit = Self::combine_unit(self.unit, other.unit, self.min >= 0.0 && other.min >= 0.0)?;
        Some(Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
            unit,
        })
    }
}

impl<'a> LengthTokens<'a> {
    pub(super) fn new(program: &'a LinkedProgram) -> Self {
        let mut themes = BTreeMap::<_, Vec<_>>::new();
        for (module, linked) in program.modules.iter().enumerate() {
            let source = Source { program, module };
            for theme in linked.ast.themes() {
                let Some((origin, schema)) = theme
                    .schema()
                    .and_then(|schema| source.resolve(&name(schema)))
                else {
                    continue;
                };
                themes
                    .entry(origin.at(schema))
                    .or_default()
                    .push((source, theme));
            }
        }
        Self { themes }
    }

    pub(super) fn all(
        &self,
        source: Source<'_>,
        value: &Expr,
        predicate: impl Fn(Measurement) -> bool,
    ) -> bool {
        self.measurements(source, value.clone(), 0, &mut 256)
            .is_some_and(|values| values.into_iter().all(predicate))
    }

    pub(super) fn same(&self, source: Source<'_>, min: &Expr, max: &Expr) -> bool {
        let Some(values) = self.measurements(source, min.clone(), 0, &mut 256) else {
            return false;
        };
        if min.syntax().text() == max.syntax().text() {
            return true;
        }
        let Some(first) = values.first().copied() else {
            return false;
        };
        values.into_iter().all(|value| value == first)
            && self.all(source, max, |value| value == first)
    }

    pub(super) fn resolve_bounds(
        &self,
        source: Source<'_>,
        value: &Expr,
        defaults: &BTreeMap<String, (usize, Expr)>,
        bindings: Option<&skins::Bindings>,
    ) -> Option<LengthBounds> {
        self.bounds_expr(source, value.clone(), defaults, bindings, 0, &mut 256)
    }

    pub(super) fn resolve_scalar(
        &self,
        source: Source<'_>,
        value: &Expr,
        defaults: &BTreeMap<String, (usize, Expr)>,
        bindings: Option<&skins::Bindings>,
    ) -> Option<(f64, f64)> {
        self.scalar_bounds(source, value.clone(), defaults, bindings, 0, &mut 128)
    }

    pub(super) fn color_always_transparent(
        &self,
        source: Source<'_>,
        value: &Expr,
        defaults: &BTreeMap<String, (usize, Expr)>,
        bindings: Option<&skins::Bindings>,
    ) -> bool {
        self.transparent_color(source, value.clone(), defaults, bindings, 0, &mut 128)
    }

    fn transparent_color(
        &self,
        source: Source<'_>,
        value: Expr,
        defaults: &BTreeMap<String, (usize, Expr)>,
        bindings: Option<&skins::Bindings>,
        depth: usize,
        budget: &mut usize,
    ) -> bool {
        let Some(rem) = budget.checked_sub(1) else {
            return false;
        };
        *budget = rem;
        if depth >= 32 {
            return false;
        }
        let Some(expr) = ungroup(value) else {
            return false;
        };
        if let Some(tok) = super::literal(&expr) {
            let text = tok.text();
            if let Some(hex) = text.strip_prefix('#') {
                return match hex.len() {
                    4 => hex.ends_with('0'),
                    8 => hex.ends_with("00"),
                    _ => false,
                };
            }
            return false;
        }
        match expr {
            Expr::Ternary(ternary) => {
                let b = bindings.cloned().unwrap_or_default();
                let mut saw = false;
                for branch in b.ternary_branches(&ternary) {
                    saw = true;
                    if !self.transparent_color(
                        source,
                        branch,
                        defaults,
                        bindings,
                        depth + 1,
                        budget,
                    ) {
                        return false;
                    }
                }
                saw
            }
            Expr::Match(choice) => {
                let b = bindings.cloned().unwrap_or_default();
                let mut saw = false;
                for branch in b.match_branches(&choice) {
                    saw = true;
                    if !self.transparent_color(
                        source,
                        branch,
                        defaults,
                        bindings,
                        depth + 1,
                        budget,
                    ) {
                        return false;
                    }
                }
                saw
            }
            Expr::Call(call) => {
                let Some(func) = call.name().map(name) else {
                    return false;
                };
                if func == "with_alpha" {
                    let mut args = call.arguments().filter_map(|arg| arg.value());
                    let _color = args.next();
                    let Some(alpha) = args.next() else {
                        return false;
                    };
                    return self
                        .scalar_bounds(source, alpha, defaults, bindings, depth + 1, budget)
                        .is_some_and(|(_, hi)| hi <= 0.0);
                }
                if func == "rgba" {
                    let mut args = call.arguments().filter_map(|arg| arg.value());
                    let Some(alpha) = args.nth(3) else {
                        return false;
                    };
                    return self
                        .scalar_bounds(source, alpha, defaults, bindings, depth + 1, budget)
                        .is_some_and(|(_, hi)| hi <= 0.0);
                }
                false
            }
            Expr::Name(ident) => {
                let Some(ident_tok) = ident.name() else {
                    return false;
                };
                let ident_name = name(ident_tok);
                if let Some((module, bound)) = bindings.and_then(|b| b.raw_expr(&ident_name)) {
                    let next_source = Source {
                        program: source.program,
                        module,
                    };
                    return self.transparent_color(
                        next_source,
                        bound.clone(),
                        defaults,
                        None,
                        depth + 1,
                        budget,
                    );
                }
                if let Some((module, local)) = defaults.get(&ident_name) {
                    let next_source = Source {
                        program: source.program,
                        module: *module,
                    };
                    return self.transparent_color(
                        next_source,
                        local.clone(),
                        defaults,
                        None,
                        depth + 1,
                        budget,
                    );
                }
                let Some((origin, decl)) = source.resolve(&ident_name) else {
                    return false;
                };
                if !matches!(decl.kind(), K::ConstDecl | K::PureAlias) {
                    return false;
                }
                let Some(init) = ast::child(decl) else {
                    return false;
                };
                self.transparent_color(origin, init, defaults, None, depth + 1, budget)
            }
            Expr::Token(query) => {
                let Some(path) = query.path() else {
                    return false;
                };
                let head = path
                    .head()
                    .map(|token| token.text().to_owned())
                    .collect::<Vec<_>>()
                    .join("::");
                let Some(segments) = path
                    .segments()
                    .map(|segment| match segment {
                        ast::TokenSegment::Field(field) => key(Some(field)),
                        ast::TokenSegment::StringIndex(index) => {
                            fret_syntax::decode_string_literal(index.text())
                        }
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                let Some((origin, schema)) = source.resolve(&head) else {
                    return false;
                };
                let Some(base) = token_value(schema, &segments, false) else {
                    return false;
                };
                if !self.transparent_color(origin, base, defaults, None, depth + 1, budget) {
                    return false;
                }
                for (theme_source, theme) in
                    self.themes.get(&origin.at(schema)).into_iter().flatten()
                {
                    if let Some(theme_val) = token_value(theme.syntax(), &segments, true)
                        && !self.transparent_color(
                            *theme_source,
                            theme_val,
                            defaults,
                            None,
                            depth + 1,
                            budget,
                        )
                    {
                        return false;
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn scalar_bounds(
        &self,
        source: Source<'_>,
        value: Expr,
        defaults: &BTreeMap<String, (usize, Expr)>,
        bindings: Option<&skins::Bindings>,
        depth: usize,
        budget: &mut usize,
    ) -> Option<(f64, f64)> {
        *budget = budget.checked_sub(1)?;
        if depth >= 32 {
            return None;
        }
        if let Some((num, "")) = measure(source, &value) {
            return Some((num, num));
        }
        match ungroup(value)? {
            Expr::Prefix(prefix) if prefix.operator()?.kind() == K::Minus => {
                let (lo, hi) = self.scalar_bounds(
                    source,
                    prefix.operand()?,
                    defaults,
                    bindings,
                    depth + 1,
                    budget,
                )?;
                Some((-hi, -lo))
            }
            Expr::Name(ident) => {
                let ident_name = name(ident.name()?);
                if let Some((module, bound)) = bindings.and_then(|b| b.raw_expr(&ident_name)) {
                    return self.scalar_bounds(
                        Source {
                            program: source.program,
                            module,
                        },
                        bound.clone(),
                        defaults,
                        None,
                        depth + 1,
                        budget,
                    );
                }
                if let Some((module, local)) = defaults.get(&ident_name) {
                    return self.scalar_bounds(
                        Source {
                            program: source.program,
                            module: *module,
                        },
                        local.clone(),
                        defaults,
                        None,
                        depth + 1,
                        budget,
                    );
                }
                let (origin, decl) = source.resolve(&ident_name)?;
                if !matches!(decl.kind(), K::ConstDecl | K::PureAlias) {
                    return None;
                }
                self.scalar_bounds(origin, ast::child(decl)?, defaults, None, depth + 1, budget)
            }
            Expr::Ternary(ternary) => {
                let b = bindings.cloned().unwrap_or_default();
                let mut acc: Option<(f64, f64)> = None;
                for branch in b.ternary_branches(&ternary) {
                    let (lo, hi) =
                        self.scalar_bounds(source, branch, defaults, bindings, depth + 1, budget)?;
                    acc = Some(match acc {
                        None => (lo, hi),
                        Some((a_lo, a_hi)) => (a_lo.min(lo), a_hi.max(hi)),
                    });
                }
                acc
            }
            Expr::Match(choice) => {
                let b = bindings.cloned().unwrap_or_default();
                let mut acc: Option<(f64, f64)> = None;
                for branch in b.match_branches(&choice) {
                    let (lo, hi) =
                        self.scalar_bounds(source, branch, defaults, bindings, depth + 1, budget)?;
                    acc = Some(match acc {
                        None => (lo, hi),
                        Some((a_lo, a_hi)) => (a_lo.min(lo), a_hi.max(hi)),
                    });
                }
                acc
            }
            _ => None,
        }
    }

    fn bounds_expr(
        &self,
        source: Source<'_>,
        value: Expr,
        defaults: &BTreeMap<String, (usize, Expr)>,
        bindings: Option<&skins::Bindings>,
        depth: usize,
        budget: &mut usize,
    ) -> Option<LengthBounds> {
        *budget = budget.checked_sub(1)?;
        if depth >= 32 {
            return None;
        }
        if let Some(m) = measure(source, &value) {
            return LengthBounds::from_measurement(m);
        }
        let expr = ungroup(value)?;
        match expr {
            Expr::Prefix(prefix) if prefix.operator()?.kind() == K::Minus => {
                let inner = self.bounds_expr(
                    source,
                    prefix.operand()?,
                    defaults,
                    bindings,
                    depth + 1,
                    budget,
                )?;
                Some(LengthBounds {
                    min: -inner.max,
                    max: -inner.min,
                    unit: inner.unit,
                })
            }
            Expr::Token(_) => {
                let raw = self.measurements(source, expr, depth + 1, budget)?;
                let mut acc: Option<LengthBounds> = None;
                for m in raw {
                    let b = LengthBounds::from_measurement(m)?;
                    acc = Some(match acc {
                        None => b,
                        Some(prev) => prev.union(b)?,
                    });
                }
                acc
            }
            Expr::Name(ident) => {
                let ident_name = name(ident.name()?);
                if let Some((module, bound)) = bindings.and_then(|b| b.raw_expr(&ident_name)) {
                    let next_source = Source {
                        program: source.program,
                        module,
                    };
                    return self.bounds_expr(
                        next_source,
                        bound.clone(),
                        defaults,
                        None,
                        depth + 1,
                        budget,
                    );
                }
                if let Some((module, local)) = defaults.get(&ident_name) {
                    let next_source = Source {
                        program: source.program,
                        module: *module,
                    };
                    return self.bounds_expr(
                        next_source,
                        local.clone(),
                        defaults,
                        None,
                        depth + 1,
                        budget,
                    );
                }
                let raw = self.measurements(source, Expr::Name(ident), depth + 1, budget)?;
                let mut acc: Option<LengthBounds> = None;
                for m in raw {
                    let b = LengthBounds::from_measurement(m)?;
                    acc = Some(match acc {
                        None => b,
                        Some(prev) => prev.union(b)?,
                    });
                }
                acc
            }
            Expr::Ternary(ternary) => {
                let b = bindings.cloned().unwrap_or_default();
                let mut acc: Option<LengthBounds> = None;
                for branch in b.ternary_branches(&ternary) {
                    let iv =
                        self.bounds_expr(source, branch, defaults, bindings, depth + 1, budget)?;
                    acc = Some(match acc {
                        None => iv,
                        Some(prev) => prev.union(iv)?,
                    });
                }
                acc
            }
            Expr::Match(choice) => {
                let b = bindings.cloned().unwrap_or_default();
                let mut acc: Option<LengthBounds> = None;
                for branch in b.match_branches(&choice) {
                    let iv =
                        self.bounds_expr(source, branch, defaults, bindings, depth + 1, budget)?;
                    acc = Some(match acc {
                        None => iv,
                        Some(prev) => prev.union(iv)?,
                    });
                }
                acc
            }
            Expr::Binary(binary) => {
                let mut operands = binary.operands();
                let lhs = operands.next()?;
                let rhs = operands.next()?;
                let op = binary.operator()?.kind();
                match op {
                    K::Plus => {
                        let a =
                            self.bounds_expr(source, lhs, defaults, bindings, depth + 1, budget)?;
                        let b =
                            self.bounds_expr(source, rhs, defaults, bindings, depth + 1, budget)?;
                        let unit = LengthBounds::combine_unit(
                            a.unit,
                            b.unit,
                            a.min >= 0.0 && b.min >= 0.0,
                        )?;
                        Some(LengthBounds {
                            min: a.min + b.min,
                            max: a.max + b.max,
                            unit,
                        })
                    }
                    K::Minus => {
                        let a =
                            self.bounds_expr(source, lhs, defaults, bindings, depth + 1, budget)?;
                        let b =
                            self.bounds_expr(source, rhs, defaults, bindings, depth + 1, budget)?;
                        let unit = LengthBounds::combine_unit(a.unit, b.unit, false)?;
                        Some(LengthBounds {
                            min: a.min - b.max,
                            max: a.max - b.min,
                            unit,
                        })
                    }
                    K::Star => {
                        if let Some((s_lo, s_hi)) = self.scalar_bounds(
                            source,
                            lhs.clone(),
                            defaults,
                            bindings,
                            depth + 1,
                            budget,
                        ) {
                            let b = self.bounds_expr(
                                source,
                                rhs,
                                defaults,
                                bindings,
                                depth + 1,
                                budget,
                            )?;
                            let corners = [s_lo * b.min, s_lo * b.max, s_hi * b.min, s_hi * b.max];
                            let min = corners.into_iter().reduce(f64::min)?;
                            let max = corners.into_iter().reduce(f64::max)?;
                            Some(LengthBounds {
                                min,
                                max,
                                unit: b.unit,
                            })
                        } else if let Some((s_lo, s_hi)) =
                            self.scalar_bounds(source, rhs, defaults, bindings, depth + 1, budget)
                        {
                            let a = self.bounds_expr(
                                source,
                                lhs,
                                defaults,
                                bindings,
                                depth + 1,
                                budget,
                            )?;
                            let corners = [a.min * s_lo, a.min * s_hi, a.max * s_lo, a.max * s_hi];
                            let min = corners.into_iter().reduce(f64::min)?;
                            let max = corners.into_iter().reduce(f64::max)?;
                            Some(LengthBounds {
                                min,
                                max,
                                unit: a.unit,
                            })
                        } else {
                            None
                        }
                    }
                    K::Slash => {
                        let (s_lo, s_hi) =
                            self.scalar_bounds(source, rhs, defaults, bindings, depth + 1, budget)?;
                        if s_lo <= 0.0 || s_hi <= 0.0 {
                            return None;
                        }
                        let a =
                            self.bounds_expr(source, lhs, defaults, bindings, depth + 1, budget)?;
                        let corners = [a.min / s_lo, a.min / s_hi, a.max / s_lo, a.max / s_hi];
                        let min = corners.into_iter().reduce(f64::min)?;
                        let max = corners.into_iter().reduce(f64::max)?;
                        Some(LengthBounds {
                            min,
                            max,
                            unit: a.unit,
                        })
                    }
                    _ => None,
                }
            }
            Expr::Call(call) => {
                let func = name(call.name()?);
                match func.as_str() {
                    "min" | "max" => {
                        let mut args = call.arguments().filter_map(|arg| arg.value());
                        let a = self.bounds_expr(
                            source,
                            args.next()?,
                            defaults,
                            bindings,
                            depth + 1,
                            budget,
                        )?;
                        let b = self.bounds_expr(
                            source,
                            args.next()?,
                            defaults,
                            bindings,
                            depth + 1,
                            budget,
                        )?;
                        let unit = LengthBounds::combine_unit(
                            a.unit,
                            b.unit,
                            a.min >= 0.0 && b.min >= 0.0,
                        )?;
                        let (min, max) = if func == "max" {
                            (a.min.max(b.min), a.max.max(b.max))
                        } else {
                            (a.min.min(b.min), a.max.min(b.max))
                        };
                        Some(LengthBounds { min, max, unit })
                    }
                    "clamp" => {
                        let mut args = call.arguments().filter_map(|arg| arg.value());
                        let lo = self.bounds_expr(
                            source,
                            args.next()?,
                            defaults,
                            bindings,
                            depth + 1,
                            budget,
                        )?;
                        let mid_expr = args.next()?;
                        let hi = self.bounds_expr(
                            source,
                            args.next()?,
                            defaults,
                            bindings,
                            depth + 1,
                            budget,
                        )?;
                        let unit = LengthBounds::combine_unit(
                            lo.unit,
                            hi.unit,
                            lo.min >= 0.0 && hi.min >= 0.0,
                        )?;
                        if let Some(mid) = self.bounds_expr(
                            source,
                            mid_expr,
                            defaults,
                            bindings,
                            depth + 1,
                            budget,
                        ) {
                            let unit = LengthBounds::combine_unit(
                                unit,
                                mid.unit,
                                lo.min >= 0.0 && hi.min >= 0.0 && mid.min >= 0.0,
                            )?;
                            let min = mid.min.max(lo.min).min(hi.min.max(lo.min));
                            let max = mid.max.max(lo.max).min(hi.max.max(lo.max));
                            Some(LengthBounds { min, max, unit })
                        } else {
                            // Even when the middle expression is dynamic (`.fit`, `1fr`, etc.),
                            // `clamp(lo, mid, hi)` is provably bounded by `[lo.min, hi.max]`.
                            Some(LengthBounds {
                                min: lo.min,
                                max: hi.max.max(lo.max),
                                unit,
                            })
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn measurements(
        &self,
        source: Source<'_>,
        value: Expr,
        depth: usize,
        budget: &mut usize,
    ) -> Option<Vec<Measurement>> {
        *budget = budget.checked_sub(1)?;
        if depth >= 32 {
            return None;
        }
        if let Some(value) = measure(source, &value) {
            return Some(vec![value]);
        }
        match ungroup(value)? {
            Expr::Token(query) => {
                let path = query.path()?;
                let head = path
                    .head()
                    .map(|token| token.text().to_owned())
                    .collect::<Vec<_>>()
                    .join("::");
                let path = path
                    .segments()
                    .map(|segment| match segment {
                        ast::TokenSegment::Field(field) => key(Some(field)),
                        ast::TokenSegment::StringIndex(index) => {
                            fret_syntax::decode_string_literal(index.text())
                        }
                    })
                    .collect::<Option<Vec<_>>>()?;
                if path.first().is_some_and(|key| key == "font") {
                    return None;
                }
                let (origin, schema) = source.resolve(&head)?;
                let base = token_value(schema, &path, false)?;
                let mut values = self.measurements(origin, base, depth + 1, budget)?;
                for (theme_source, theme) in
                    self.themes.get(&origin.at(schema)).into_iter().flatten()
                {
                    if let Some(value) = token_value(theme.syntax(), &path, true) {
                        values.extend(self.measurements(
                            *theme_source,
                            value,
                            depth + 1,
                            budget,
                        )?);
                    }
                }
                Some(values)
            }
            Expr::Name(value) => {
                let (origin, declaration) = source.resolve(&name(value.name()?))?;
                if !matches!(declaration.kind(), K::ConstDecl | K::PureAlias) {
                    return None;
                }
                self.measurements(origin, ast::child(declaration)?, depth + 1, budget)
            }
            Expr::Ternary(value) => {
                let mut values = Vec::new();
                for branch in skins::Bindings::default().ternary_branches(&value) {
                    values.extend(self.measurements(source, branch, depth + 1, budget)?);
                }
                (!values.is_empty()).then_some(values)
            }
            _ => None,
        }
    }
}

fn token_value(node: &SyntaxNode, path: &[String], theme: bool) -> Option<Expr> {
    let (head, tail) = path.split_first()?;
    for child in node.children() {
        if tail.is_empty() {
            let (key, value) = if theme {
                let Some(field) = ast::ThemeField::cast(child) else {
                    continue;
                };
                (field.key(), field.value())
            } else {
                let Some(field) = ast::TokenField::cast(child) else {
                    continue;
                };
                (field.key(), field.value())
            };
            if key.and_then(token_key).as_ref() == Some(head) {
                return value;
            }
        } else {
            let key = if theme {
                ast::ThemeGroup::cast(child.clone()).and_then(|group| group.key())
            } else {
                ast::TokenGroup::cast(child.clone()).and_then(|group| group.key())
            };
            if key.and_then(token_key).as_ref() == Some(head) {
                return token_value(&child, tail, theme);
            }
        }
    }
    None
}
