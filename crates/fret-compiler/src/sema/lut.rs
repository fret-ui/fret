//! Static style values and the variant-major, masked pseudo-state index used by ABI v1.
use super::{
    ConstValue as V, HirResolver, SkinSummary, expr::PSEUDO_STATES, resolve::eval_binary_const,
};
use crate::{
    CompilerDiagnostic,
    hir::*,
    query::{Inputs, QueryError},
};
use std::collections::BTreeMap;

/// A style assignment preserves its guard and part even when its value folds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Style {
    part: Option<String>,
    name: String,
    expr: ExprId,
    guard: Option<usize>,
    value: Option<V>,
}
impl Style {
    /// Target part, or the skin root.
    pub fn part(&self) -> Option<&str> {
        self.part.as_deref()
    }
    /// Canonical property spelling.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Body-local expression for late evaluation.
    pub fn expression(&self) -> ExprId {
        self.expr
    }
    /// Index in the skin's preorder predicate list.
    pub fn guard(&self) -> Option<usize> {
        self.guard
    }
    /// Folded value under this theme, when independent of live inputs.
    pub fn value(&self) -> Option<&V> {
        self.value.as_ref()
    }
}
/// Rows use first-occurrence numbering. A true flag marks a residual runtime test.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StateTable {
    /// State bits in ABI order.
    pub pseudo_mask: u16,
    /// Discrete parameter cardinalities, including the trailing nullable case.
    pub axes: Vec<u16>,
    /// Guards in lexical preorder, with parent indices.
    pub guards: Vec<(ExprId, Option<usize>)>,
    /// Active guard index and residual flag per unique row.
    pub rows: Vec<Vec<(usize, bool)>>,
    /// First parameter varies fastest within each variant, then states vary within each variant.
    pub entries: Vec<u16>,
}
/// Per-package frozen specialization result. None selects schema defaults.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ThemeSkinLut {
    /// One dynamic-theme-safe table per skin.
    pub states: BTreeMap<OwnerId, StateTable>,
    /// Ordered assignments keyed by (theme, skin).
    pub styles: BTreeMap<(Option<OwnerId>, OwnerId), Vec<Style>>,
    /// Folded and alias-resolved values by (theme, schema).
    pub tokens: BTreeMap<(Option<OwnerId>, OwnerId), BTreeMap<String, V>>,
}

fn collect(
    b: &BodyHir,
    block: Block,
    part: Option<&str>,
    parent: Option<usize>,
    s: &mut StateTable,
    out: &mut Vec<Style>,
) {
    for &stmt in b.block(block).unwrap_or_default() {
        match stmt {
            HirStmt::Attr(a) => {
                if let Some(&HirAttr::Property(Some(name), expr)) = b.attrs().get(a) {
                    out.push(Style {
                        part: part.map(str::to_owned),
                        name: b.text(name).unwrap_or_default().into(),
                        expr,
                        guard: parent,
                        value: None,
                    });
                }
            }
            HirStmt::Rule(r) => {
                if let Some(rule) = b.rules().get(r) {
                    let index = s.guards.len();
                    s.guards.push((rule.condition, parent));
                    collect(b, rule.effects, part, Some(index), s, out);
                }
            }
            HirStmt::Control(Control::Part, p) => {
                let name = b
                    .block(p)
                    .unwrap_or_default()
                    .iter()
                    .find_map(|st| match *st {
                        HirStmt::Label(n) | HirStmt::Binder(n) => b.text(n),
                        _ => None,
                    });
                collect(b, p, name, parent, s, out);
            }
            HirStmt::Control(Control::Scope, inner) => collect(b, inner, part, parent, s, out),
            HirStmt::Skin(id) => {
                if let Some(skin) = b.skins().get(id) {
                    collect(b, skin.effects, part, parent, s, out)
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn pseudo(name: &str) -> Option<u16> {
    PSEUDO_STATES
        .iter()
        .position(|&n| n == name)
        .map(|i| 1 << i)
}
fn predicate(
    b: &BodyHir,
    e: ExprId,
    args: &BTreeMap<String, V>,
    bits: u16,
    mask: &mut u16,
) -> Option<V> {
    let mut eval = |e| predicate(b, e, args, bits, mask);
    match *b.exprs().get(e)? {
        HirExpr::Group(x) => eval(x),
        HirExpr::DotMember { name, .. } => {
            let name = b.text(name)?;
            if let Some(bit) = pseudo(name) {
                *mask |= bit;
                Some(V::Bool(bits & bit != 0))
            } else if matches!(name, "high_contrast" | "reduced_motion") {
                None
            } else {
                Some(V::Enum {
                    variant: 0,
                    name: name.into(),
                    payload: None,
                })
            }
        }
        HirExpr::Ident(n) => args.get(b.text(n)?).cloned(),
        HirExpr::Literal(Literal::Bool(v)) => Some(V::Bool(v)),
        HirExpr::Literal(Literal::Null) => Some(V::Null),
        HirExpr::Unary {
            op: UnaryOp::Not,
            expr,
        } => {
            if let V::Bool(v) = eval(expr)? {
                Some(V::Bool(!v))
            } else {
                None
            }
        }
        HirExpr::Binary { op, lhs, rhs } => {
            let (a, c) = (eval(lhs), eval(rhs));
            match (op, &a, &c) {
                (BinaryOp::And, Some(V::Bool(false)), _)
                | (BinaryOp::And, _, Some(V::Bool(false))) => Some(V::Bool(false)),
                (BinaryOp::Or, Some(V::Bool(true)), _) | (BinaryOp::Or, _, Some(V::Bool(true))) => {
                    Some(V::Bool(true))
                }
                _ => eval_binary_const(op, a?, c?),
            }
        }
        HirExpr::Ternary {
            cond,
            then_expr,
            else_expr,
        } => {
            let (condition, a, c) = (eval(cond), eval(then_expr), eval(else_expr));
            if let Some(V::Bool(true)) = condition {
                a
            } else if condition == Some(V::Bool(false)) {
                c
            } else {
                None
            }
        }
        _ => None,
    }
}
fn states(
    i: &Inputs,
    owner: OwnerId,
    skin: &SkinSummary,
    b: &BodyHir,
    s: &mut StateTable,
    remaining: &mut usize,
) -> Result<(), String> {
    let mut axes = Vec::new();
    let mut variants = 1u64;
    for p in &skin.parameters {
        let label = p.ty_label.trim_end_matches('?');
        let mut values = if label == "Bool" {
            vec![V::Bool(false), V::Bool(true)]
        } else {
            let sym = i.scopes[&owner.file].resolve(label);
            let def = sym.and_then(|x| i.tables.get(&x.owner.file)?.enums.get(&x.owner));
            let Some(def) = def else {
                return Err(format!("unresolved discrete skin parameter {}", p.name));
            };
            def.variants
                .iter()
                .map(|(n, _)| V::Enum {
                    variant: 0,
                    name: n.clone(),
                    payload: None,
                })
                .collect()
        };
        if p.ty_label.ends_with('?') {
            values.push(V::Null);
        }
        if values.is_empty() {
            return Err("empty skin parameter domain".into());
        }
        variants = variants.saturating_mul(values.len() as u64);
        axes.push((&p.name, values));
    }
    if variants > 64 {
        return Err(format!(
            "skin parameter combinations require {variants} variants (limit 64 variants)"
        ));
    }
    let mut args = BTreeMap::new();
    for &(e, _) in &s.guards {
        predicate(b, e, &args, 0, &mut s.pseudo_mask);
    }
    let count = variants << s.pseudo_mask.count_ones();
    if count > 512 {
        let names = axes
            .iter()
            .map(|(n, v)| format!("{n} ({})", v.len()))
            .chain(
                PSEUDO_STATES
                    .iter()
                    .filter(|n| pseudo(n).unwrap_or(0) & s.pseudo_mask != 0)
                    .map(|n| format!(".{n} (2)")),
            )
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "skin `{}` pseudo-state LUT requires {count} entries (limit 512 entries) across {names}",
            skin.name
        ));
    }
    *remaining = remaining
        .checked_sub((count as usize).saturating_mul(s.guards.len() + 1))
        .ok_or_else(|| "package predicate budget exceeded".to_string())?;
    s.axes = axes.iter().map(|(_, v)| v.len() as u16).collect();
    let mut unique = BTreeMap::new();
    let mut active = vec![false; s.guards.len()];
    for mut variant in 0..variants as usize {
        for &(name, ref vals) in &axes {
            args.insert(name.clone(), vals[variant % vals.len()].clone());
            variant /= vals.len();
        }
        let mut bits = 0u16;
        loop {
            let mut row = Vec::new();
            for (n, &(e, parent)) in s.guards.iter().enumerate() {
                let value = if parent.is_some_and(|p| !active[p]) {
                    Some(V::Bool(false))
                } else {
                    predicate(b, e, &args, bits, &mut 0)
                };
                active[n] = value != Some(V::Bool(false));
                if active[n] {
                    row.push((n, value != Some(V::Bool(true))));
                }
            }
            let next = unique.len() as u16;
            s.entries.push(*unique.entry(row).or_insert(next));
            bits = bits.wrapping_sub(s.pseudo_mask) & s.pseudo_mask;
            if bits == 0 {
                break;
            }
        }
    }
    s.rows.resize_with(unique.len(), Vec::new);
    for (row, index) in unique {
        s.rows[usize::from(index)] = row;
    }
    Ok(())
}

pub(crate) fn specialize(i: &Inputs) -> Result<ThemeSkinLut, QueryError> {
    let u = i.universe();
    let mut lut = ThemeSkinLut::default();
    let mut themes = vec![None];
    for lib in i.libraries.values() {
        for (&owner, schema) in &lib.tokens {
            lut.tokens.insert(
                (None, owner),
                schema
                    .slots
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.value.clone()?)))
                    .collect(),
            );
        }
        for (&owner, theme) in &lib.themes {
            if let Some(schema) = theme.schema_owner {
                lut.tokens
                    .insert((Some(owner), schema), theme.values.clone());
                themes.push(Some(theme));
            }
        }
    }
    let mut remaining = 4_194_304usize;
    for (&owner, skin) in i.tables.values().flat_map(|t| &t.skins) {
        let (snap, _, b) = u.body(owner).ok_or(QueryError::InconsistentValue)?;
        let err = |msg: String| {
            QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                "E416",
                u.path(owner.file),
                super::owner_span(snap, owner),
                msg,
            )])
        };
        let mut s = StateTable::default();
        let mut styles = Vec::new();
        collect(b, b.root().fields, None, None, &mut s, &mut styles);
        states(i, owner, skin, b, &mut s, &mut remaining).map_err(err)?;
        remaining = remaining
            .checked_sub(
                themes
                    .len()
                    .saturating_mul(styles.len() + 1)
                    .saturating_mul(s.rows.len()),
            )
            .ok_or_else(|| err("package specialization budget exceeded".into()))?;
        for &theme in &themes {
            let mut resolver = HirResolver::new(&u);
            resolver.specialized = theme;
            let mut values = styles.clone();
            for style in &mut values {
                style.value =
                    resolver.eval_const_expr(owner, b, style.expr, &BTreeMap::new(), None);
            }
            lut.styles
                .insert((theme.and_then(|t| t.owner), owner), values);
        }
        lut.states.insert(owner, s);
    }
    Ok(lut)
}
