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
