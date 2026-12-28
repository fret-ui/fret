//! Static style values and the variant-major, masked pseudo-state index used by ABI v1.
mod package;
pub(crate) use package::override_target;

use super::{
    ConstValue as V, HirResolver, SkinSummary, TypeId, TypeKind,
    resolve::{eval_binary_const, extract_fn_params, is_root_props_param},
    types::{NominalKind, PrimitiveType, TypeSubst},
};
use crate::{
    CompilerDiagnostic,
    hir::*,
    model::expr::PSEUDO_STATES,
    query::{Inputs, PackageId, QueryError},
};
use std::collections::{BTreeMap, BTreeSet};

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
pub struct StateTable<M = u32> {
    /// State bits in ABI order.
    pub pseudo_mask: M,
    /// Entry ranges for enabled and disabled buckets per variant.
    pub buckets: Vec<[(u32, usize); 2]>,
    /// Semantic cascade tier per guard, in source order.
    pub tiers: Vec<u8>,
    /// Per-guard implicit enabled-only filters in lexical order.
    pub auto_disabled_gate: Vec<bool>,
    pub(crate) authored_mask: u32,
    /// Previous sibling in an exclusive when/match ladder.
    pub previous: Vec<Option<usize>>,
    /// Pattern guard on a match input.
    pub patterns: Vec<Option<Handle<HirPattern>>>,
    /// Terminal else guards have no expression of their own.
    pub otherwise: BTreeSet<usize>,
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
pub struct ThemeSkinLut<M = u32> {
    /// One dynamic-theme-safe table per skin.
    pub states: BTreeMap<OwnerId, StateTable<M>>,
    /// Ordered assignments keyed by (theme, skin).
    pub styles: BTreeMap<(Option<OwnerId>, OwnerId), Vec<Style>>,
    /// Folded and alias-resolved values by (theme, schema).
    pub tokens: BTreeMap<(Option<OwnerId>, OwnerId), BTreeMap<String, V>>,
}

type LetEnv = Vec<(String, Option<Handle<HirType>>, ExprId)>;

fn target_name(b: &BodyHir, block: Block) -> Option<String> {
    b.block(block)?.iter().find_map(|st| match *st {
        HirStmt::Label(n) | HirStmt::Binder(n) => b.text(n).map(str::to_owned),
        HirStmt::Expr(e) => super::body_path_string(b, e),
        _ => None,
    })
}

fn let_binding(b: &BodyHir, binding: Block) -> Option<(String, Option<Handle<HirType>>, ExprId)> {
    let mut name = None;
    let mut ty = None;
    let mut expr = None;
    for &st in b.block(binding)? {
        match st {
            HirStmt::Binder(k) | HirStmt::Label(k) => name = b.text(k).map(str::to_owned),
            HirStmt::Pattern(p) => {
                if let Some(&HirPattern::Bind(k)) = b.patterns().get(p) {
                    name = b.text(k).map(str::to_owned);
                }
            }
            HirStmt::Type(t) => ty = Some(t),
            HirStmt::Expr(e) => expr = Some(e),
            _ => {}
        }
    }
    Some((name?, ty, expr?))
}

struct Collector<'a> {
    lets: LetEnv,
    guard_lets: Vec<LetEnv>,
    states: &'a mut StateTable<u32>,
    out: &'a mut Vec<Style>,
}

impl Collector<'_> {
    fn collect(&mut self, b: &BodyHir, block: Block, part: Option<&str>, parent: Option<usize>) {
        let saved = self.lets.len();
        for &stmt in b.block(block).unwrap_or_default() {
            match stmt {
                HirStmt::Attr(a) => match b.attrs().get(a) {
                    Some(HirAttr::Property(Some(name), expr)) => {
                        let name = b.text(*name).unwrap_or_default();
                        if matches!(name, "gradient" | "bg_image" | "material" | "skin")
                            || name == "opacity"
                                && !matches!(
                                    b.exprs().get(*expr),
                                    Some(HirExpr::Literal(Literal::Float(_) | Literal::Int(_)))
                                )
                        {
                            self.out.push(Style {
                                part: part.map(str::to_owned),
                                name: "__contrast_unknown".into(),
                                expr: *expr,
                                guard: parent,
                                value: None,
                            });
                        }
                        self.out.push(Style {
                            part: part.map(str::to_owned),
                            name: name.into(),
                            expr: *expr,
                            guard: parent,
                            value: None,
                        });
                    }
                    Some(HirAttr::Spread(_)) => {
                        if let Some((expression, _)) = b.exprs().iter().next() {
                            self.out.push(Style {
                                part: part.map(str::to_owned),
                                name: "__contrast_unknown".into(),
                                expr: expression,
                                guard: parent,
                                value: None,
                            });
                        }
                    }
                    _ => {}
                },
                HirStmt::Declare(Declaration::Let, binding) => {
                    if let Some(entry) = let_binding(b, binding) {
                        self.lets.push(entry);
                    }
                }
                HirStmt::Rule(r) => {
                    if let Some(rule) = b.rules().get(r) {
                        let mut previous = None;
                        for (condition, effects) in super::rule_branches(b, rule) {
                            let index = self.states.guards.len();
                            if condition.is_none() {
                                self.states.otherwise.insert(index);
                            }
                            self.states
                                .guards
                                .push((condition.unwrap_or(rule.condition), parent));
                            self.states.previous.push(previous);
                            self.states.patterns.push(None);
                            self.guard_lets.push(self.lets.clone());
                            self.collect(b, effects, part, Some(index));
                            previous = Some(index);
                        }
                    }
                }
                HirStmt::SkinMatch(id) => {
                    if let Some(m) = b.skin_matches().get(id) {
                        let mut previous = None;
                        for arm in super::rule_blocks(b, stmt) {
                            let pat =
                                b.block(arm)
                                    .unwrap_or_default()
                                    .iter()
                                    .find_map(|s| match *s {
                                        HirStmt::Pattern(p) => Some(p),
                                        _ => None,
                                    });
                            let index = self.states.guards.len();
                            self.states.guards.push((m.input, parent));
                            self.states.previous.push(previous);
                            self.states.patterns.push(pat);
                            self.guard_lets.push(self.lets.clone());
                            self.collect(b, arm, part, Some(index));
                            previous = Some(index);
                        }
                    }
                }
                HirStmt::Control(Control::Part, p) => {
                    let name = target_name(b, p);
                    self.collect(b, p, name.as_deref(), parent);
                }
                HirStmt::Control(Control::Override, fields) => {
                    let name = target_name(b, fields);
                    if let Some(expression) = b.block(fields).and_then(|items| {
                        items.iter().find_map(|item| match *item {
                            HirStmt::Expr(expr) => Some(expr),
                            _ => None,
                        })
                    }) {
                        self.out.push(Style {
                            part: name.clone().or_else(|| part.map(str::to_owned)),
                            name: "__contrast_unknown".into(),
                            expr: expression,
                            guard: parent,
                            value: None,
                        });
                    }
                    for &inner in b.block(fields).unwrap_or_default() {
                        if let HirStmt::Control(Control::Scope, scope) = inner {
                            self.collect(b, scope, name.as_deref(), parent);
                        }
                    }
                }
                HirStmt::Control(Control::Scope, inner) => {
                    self.collect(b, inner, part, parent);
                }
                HirStmt::Control(Control::Spread(_), spread) => {
                    if let Some(expression) = b.block(spread).and_then(|items| {
                        items.iter().find_map(|item| match *item {
                            HirStmt::Expr(expr) => Some(expr),
                            _ => None,
                        })
                    }) {
                        self.out.push(Style {
                            part: part.map(str::to_owned),
                            name: "__contrast_unknown".into(),
                            expr: expression,
                            guard: parent,
                            value: None,
                        });
                    }
                }
                HirStmt::Skin(id) => {
                    if let Some(skin) = b.skins().get(id) {
                        self.collect(b, skin.effects, part, parent);
                    }
                }
                _ => {}
            }
        }
        self.lets.truncate(saved);
    }
}

// Compact images use the original packed pseudo-state order.
pub(crate) trait PseudoBits: Sized {
    fn bit(name: &str) -> Option<Self>;
}
impl PseudoBits for u16 {
    fn bit(name: &str) -> Option<Self> {
        crate::model::expr::FREEZE_A_STATES
            .iter()
            .position(|&n| n == name)
            .map(|i| 1 << i)
    }
}
impl PseudoBits for u32 {
    fn bit(name: &str) -> Option<Self> {
        let name = match name {
            "expanded" => "open",
            "read_only" => "readonly",
            "drag_over" => "drop_target",
            "hovered" => "hover",
            "engaged" => "active",
            "empty_state" => "empty",
            _ => name,
        };
        PSEUDO_STATES
            .iter()
            .position(|&n| n == name)
            .map(|i| 1 << i)
    }
}
pub(crate) fn pseudo<M: PseudoBits>(name: &str) -> Option<M> {
    M::bit(name)
}
// An explicit enabled-only conjunct is equivalent to the
// implicit gate. It cannot contribute any disabled-state styles.
pub(crate) fn enabled_only(b: &BodyHir, e: ExprId) -> bool {
    match b.exprs().get(super::unwrap_group(b, e)) {
        Some(&HirExpr::Unary {
            op: UnaryOp::Not,
            expr,
        }) => super::dot_member_name(b, expr) == Some("disabled"),
        Some(&HirExpr::Binary {
            op: BinaryOp::And,
            lhs,
            rhs,
        }) => enabled_only(b, lhs) || enabled_only(b, rhs),
        Some(&HirExpr::Binary { op: op @ (BinaryOp::Equal | BinaryOp::NotEqual), lhs, rhs }) => {
            [(lhs,rhs),(rhs,lhs)].into_iter().any(|(state, value)| {
                super::dot_member_name(b,state) == Some("disabled") && matches!(b.exprs().get(super::unwrap_group(b,value)), Some(HirExpr::Literal(Literal::Bool(v))) if *v == (op == BinaryOp::NotEqual))
            })
        }
        _ => false,
    }
}
pub(crate) fn is_env_preference_token(b: &BodyHir, s: Slice<Symbol>) -> bool {
    let Some(segs) = s.get(b.names()) else {
        return false;
    };
    segs.len() == 2
        && b.text(segs[0]) == Some("env")
        && matches!(
            b.text(segs[1]),
            Some("prefers_high_contrast" | "prefers_reduced_motion")
        )
}

fn is_preference_leaf(b: &BodyHir, id: ExprId) -> bool {
    match b.exprs().get(id) {
        Some(HirExpr::DotMember {
            name,
            has_argument_list: false,
            ..
        }) => matches!(b.text(*name), Some("high_contrast" | "reduced_motion")),
        Some(HirExpr::Field { field, .. })
            if b.state_receiver(id).is_some()
                || super::component::state_receiver(b, id).is_some() =>
        {
            matches!(b.text(*field), Some("high_contrast" | "reduced_motion"))
        }
        Some(HirExpr::TokenRef(s, _)) => is_env_preference_token(b, *s),
        _ => false,
    }
}

// Only positive preference overrides (`.high_contrast`, `.reduced_motion`,
// `$env.prefers_*`) enter Tier 3. Negated opt-outs such as `!.high_contrast`
// keep their normal semantic tier so they cannot override later Tier 1/2 rules.
pub(crate) fn preference_override(b: &BodyHir, e: ExprId) -> bool {
    fn walk(b: &BodyHir, e: ExprId, negated: bool) -> bool {
        let id = super::unwrap_group(b, e);
        if is_preference_leaf(b, id) {
            return !negated;
        }
        match b.exprs().get(id) {
            Some(&HirExpr::Unary {
                op: UnaryOp::Not,
                expr,
            }) => walk(b, expr, !negated),
            Some(&HirExpr::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                lhs,
                rhs,
            }) => walk(b, lhs, negated) || walk(b, rhs, negated),
            Some(&HirExpr::Binary {
                op: op @ (BinaryOp::Equal | BinaryOp::NotEqual),
                lhs,
                rhs,
            }) => {
                let bool_lit = |x| match b.exprs().get(super::unwrap_group(b, x)) {
                    Some(HirExpr::Literal(Literal::Bool(v))) => Some(*v),
                    _ => None,
                };
                if let Some(v) = bool_lit(rhs) {
                    walk(b, lhs, negated ^ (v == (op == BinaryOp::NotEqual)))
                } else if let Some(v) = bool_lit(lhs) {
                    walk(b, rhs, negated ^ (v == (op == BinaryOp::NotEqual)))
                } else {
                    walk(b, lhs, false) || walk(b, rhs, false)
                }
            }
            Some(&HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            }) => {
                walk(b, cond, false) || walk(b, then_expr, negated) || walk(b, else_expr, negated)
            }
            _ => false,
        }
    }
    walk(b, e, false)
}

const DISABLED: u32 = fret_loader::PseudoStateMask::DISABLED;
// Compiler-only axes never enter PseudoStateMask.
pub(crate) const RTL: u32 = 1 << 24;
pub(crate) const PREFERENCE: u32 = 1 << 25;

/// Preserve explicit disabled context through intervening preference guards.
#[derive(Clone, Copy, Default)]
pub(crate) struct Cascade {
    pub tier: u8,
    pub auto_disabled_gate: bool,
    explicit_disabled: bool,
}
impl Cascade {
    pub fn child(self, mask: u32, enabled_only: bool, preference_override: bool) -> Self {
        use fret_loader::PseudoStateMask as P;
        let explicit_disabled = self.explicit_disabled || mask & DISABLED != 0;
        let interactive = mask & !(RTL | PREFERENCE | DISABLED | P::FIRST_ITEM | P::LAST_ITEM) != 0;
        let tier = if mask & PREFERENCE != 0 && preference_override {
            3
        } else if mask & DISABLED != 0 && !enabled_only {
            2
        } else {
            u8::from(mask & !(RTL | PREFERENCE) != 0)
        };
        Self {
            tier: self.tier.max(tier),
            explicit_disabled,
            auto_disabled_gate: !explicit_disabled && (self.auto_disabled_gate || interactive),
        }
    }
    pub fn otherwise(self, previous: Self) -> Self {
        Self {
            tier: previous.tier.max(self.tier),
            ..self
        }
    }
}

struct PredEval<'a, 'u> {
    resolver: &'a mut HirResolver<'u>,
    owner: OwnerId,
    body: &'a BodyHir,
    param_types: &'a BTreeMap<String, TypeId>,
    args: &'a BTreeMap<String, V>,
    bits: u32,
    // During specialization the disabled bucket is fixed, but other state
    // inputs are unknown. Boolean short circuits can still eliminate axes.
    probing: bool,
    mask: Option<&'a mut u32>,
}

impl<'a, 'u> PredEval<'a, 'u> {
    fn unwrap_enum(&self, ty: TypeId) -> Option<TypeId> {
        let inner = match self.resolver.types.get(ty) {
            TypeKind::Option(inner) => *inner,
            _ => ty,
        };
        match self.resolver.types.get(inner) {
            TypeKind::Nominal(def)
                if matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum) =>
            {
                Some(inner)
            }
            _ => None,
        }
    }

    fn unwrap_option(&self, ty: TypeId) -> TypeId {
        match self.resolver.types.get(ty) {
            TypeKind::Option(inner) => *inner,
            _ => ty,
        }
    }

    fn infer_type(&mut self, e: ExprId, lets: &LetEnv, depth: u8) -> Option<TypeId> {
        if depth == 0 {
            return None;
        }
        let b = self.body;
        match *b.exprs().get(e)? {
            HirExpr::Group(x) => self.infer_type(x, lets, depth - 1),
            HirExpr::Ident(n) => {
                let name = b.text(n)?;
                if let Some(pos) = lets.iter().rposition(|(k, _, _)| k == name) {
                    if let Some(h) = lets[pos].1
                        && let Ok(ty) =
                            self.resolver
                                .resolve_hir_type(self.owner, b, h, &TypeSubst::new())
                    {
                        return Some(ty);
                    }
                    return self.infer_type(lets[pos].2, &lets[..pos].to_vec(), depth - 1);
                }
                if let Some(&ty) = self.param_types.get(name) {
                    return Some(ty);
                }
                if let Some(sym) = self.resolver.universe.resolve(self.owner.file, name)
                    && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
                    && let Some((_, _, cb)) = self.resolver.universe.body(sym.owner)
                {
                    let ty_h = cb
                        .block(cb.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })?;
                    return self
                        .resolver
                        .resolve_hir_type(sym.owner, cb, ty_h, &TypeSubst::new())
                        .ok();
                }
                None
            }
            HirExpr::Path(_) => {
                let path = super::body_path_string(b, e)?;
                if let Some(sym) = self.resolver.universe.resolve(self.owner.file, &path)
                    && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
                    && let Some((_, _, cb)) = self.resolver.universe.body(sym.owner)
                {
                    let ty_h = cb
                        .block(cb.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })?;
                    return self
                        .resolver
                        .resolve_hir_type(sym.owner, cb, ty_h, &TypeSubst::new())
                        .ok();
                }
                if let Some((owner_name, variant_name)) = path.rsplit_once("::")
                    && let Ok(ty) = self.resolver.resolve_named_type(
                        self.owner.file,
                        owner_name,
                        &[],
                        &TypeSubst::new(),
                    )
                    && self.resolver.types.variant(ty, variant_name).is_some()
                {
                    return Some(ty);
                }
                None
            }
            HirExpr::Call { callee, .. } => {
                let name = super::body_path_string(b, callee)?;
                let sym = self.resolver.universe.resolve(self.owner.file, &name)?;
                if sym.kind != ItemKind::Fn {
                    return None;
                }
                let (_, _, fb) = self.resolver.universe.body(sym.owner)?;
                let ty_h = fb
                    .block(fb.root().fields)
                    .unwrap_or_default()
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })?;
                self.resolver
                    .resolve_hir_type(sym.owner, fb, ty_h, &TypeSubst::new())
                    .ok()
            }
            HirExpr::Binary {
                op: BinaryOp::Coalesce,
                lhs,
                rhs,
            } => self
                .infer_type(lhs, lets, depth - 1)
                .map(|t| self.unwrap_option(t))
                .or_else(|| self.infer_type(rhs, lets, depth - 1)),
            HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            } => self
                .infer_type(then_expr, lets, depth - 1)
                .or_else(|| self.infer_type(else_expr, lets, depth - 1)),
            HirExpr::Match { arms, .. } => {
                for &st in b.block(arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(arm) = st
                        && let Some(&HirStmt::Expr(expr)) = b.block(arm).unwrap_or_default().last()
                        && let Some(ty) = self.infer_type(expr, lets, depth - 1)
                    {
                        return Some(ty);
                    }
                }
                None
            }
            HirExpr::Block(block) => {
                let mut inner = lets.clone();
                let mut tail = None;
                for &st in b.block(block).unwrap_or_default() {
                    match st {
                        HirStmt::Declare(Declaration::Let, binding) => {
                            if let Some(entry) = let_binding(b, binding) {
                                inner.push(entry);
                            }
                        }
                        HirStmt::Expr(expr) => tail = Some(expr),
                        _ => {}
                    }
                }
                self.infer_type(tail?, &inner, depth - 1)
            }
            HirExpr::Literal(Literal::Bool(_)) => {
                Some(self.resolver.types.primitive(PrimitiveType::Bool))
            }
            HirExpr::Literal(Literal::Int(_)) => {
                Some(self.resolver.types.primitive(PrimitiveType::Int))
            }
            HirExpr::Literal(Literal::Float(_)) => {
                Some(self.resolver.types.primitive(PrimitiveType::Number))
            }
            HirExpr::Literal(Literal::Str(_) | Literal::RawStr(_)) => {
                Some(self.resolver.types.primitive(PrimitiveType::String))
            }
            _ => None,
        }
    }

    fn match_pattern(
        &mut self,
        pat: Handle<HirPattern>,
        value: &V,
        expected: Option<TypeId>,
        bindings: &mut BTreeMap<String, V>,
        depth: u8,
    ) -> Option<bool> {
        if depth == 0 {
            return None;
        }
        let b = self.body;
        match *b.patterns().get(pat)? {
            HirPattern::Tuple(block) => {
                let V::Tuple(values) = value else {
                    return Some(false);
                };
                let mut values = values.iter();
                for stmt in b.block(block)? {
                    if let HirStmt::Pattern(p) = *stmt
                        && !self.match_pattern(p, values.next()?, None, bindings, depth - 1)?
                    {
                        return Some(false);
                    }
                }
                Some(values.next().is_none())
            }
            HirPattern::Alternative(block) => {
                for &st in b.block(block).unwrap_or_default() {
                    if let HirStmt::Pattern(case) = st {
                        let mut trial = bindings.clone();
                        if self.match_pattern(case, value, expected, &mut trial, depth - 1)? {
                            *bindings = trial;
                            return Some(true);
                        }
                    }
                }
                Some(false)
            }
            HirPattern::Bind(k) => {
                let name = b.text(k)?;
                if name != "_" {
                    bindings.insert(name.to_owned(), value.clone());
                }
                Some(true)
            }
            HirPattern::Literal(Literal::Bool(v), _) => Some(*value == V::Bool(v)),
            HirPattern::Literal(Literal::Null, _) => Some(*value == V::Null),
            HirPattern::Literal(Literal::Int(k), neg) => {
                let n = b.text(k)?.replace('_', "").parse::<i64>().ok()?;
                let n = if neg { n.checked_neg()? } else { n };
                Some(*value == V::Int(n))
            }
            HirPattern::Literal(Literal::Str(k) | Literal::RawStr(k), _) => {
                let s = super::decode_literal_string(b.text(k)?)?;
                Some(*value == V::String(s))
            }
            HirPattern::Variant(e, args, _) => {
                let V::Enum {
                    name: val_name,
                    payload: None,
                    ..
                } = value
                else {
                    return Some(false);
                };
                if !b.block(args).unwrap_or_default().is_empty() {
                    return None;
                }
                let pat_name = super::dot_member_name(b, e)
                    .map(str::to_owned)
                    .or_else(|| super::body_path_string(b, e))?;
                let variant_name = pat_name.rsplit("::").next()?;
                if let Some(enum_ty) = expected.and_then(|t| self.unwrap_enum(t))
                    && self.resolver.types.variant(enum_ty, variant_name).is_none()
                {
                    return Some(false);
                }
                Some(val_name == variant_name)
            }
            _ => None,
        }
    }

    fn eval(&mut self, e: ExprId, expected: Option<TypeId>, lets: &LetEnv, depth: u8) -> Option<V> {
        if depth == 0 {
            return None;
        }
        let b = self.body;
        let collecting = self.mask.is_some();
        match *b.exprs().get(e)? {
            HirExpr::Tuple(args) => args
                .get(b.args())?
                .iter()
                .map(|arg| {
                    if let HirArg::Value(x) = *arg {
                        self.eval(x, None, lets, depth - 1)
                    } else {
                        None
                    }
                })
                .collect::<Option<Vec<_>>>()
                .map(V::Tuple),
            HirExpr::Group(x) => self.eval(x, expected, lets, depth - 1),
            HirExpr::DotMember {
                name,
                has_argument_list: false,
                ..
            } => {
                let name = b.text(name)?;
                if let Some(enum_ty) = expected.and_then(|t| self.unwrap_enum(t)) {
                    let (variant, None) = self.resolver.types.variant(enum_ty, name)? else {
                        return None;
                    };
                    return Some(V::Enum {
                        variant,
                        name: name.into(),
                        payload: None,
                    });
                }
                if let Some(bit) = pseudo::<u32>(name).or((name == "rtl").then_some(RTL)) {
                    if let Some(mask) = self.mask.as_deref_mut() {
                        *mask |= bit;
                    }
                    if self.probing && bit != DISABLED {
                        return None;
                    }
                    Some(V::Bool(self.bits & bit != 0))
                } else if matches!(name, "high_contrast" | "reduced_motion") {
                    if let Some(mask) = self.mask.as_deref_mut() {
                        *mask |= PREFERENCE;
                    }
                    None
                } else {
                    Some(V::Enum {
                        variant: 0,
                        name: name.into(),
                        payload: None,
                    })
                }
            }
            HirExpr::Ident(n) => {
                let name = b.text(n)?;
                if let Some(pos) = lets.iter().rposition(|(k, _, _)| k == name) {
                    let let_ty = lets[pos].1.and_then(|h| {
                        self.resolver
                            .resolve_hir_type(self.owner, b, h, &TypeSubst::new())
                            .ok()
                    });
                    let prefix = lets[..pos].to_vec();
                    return self.eval(lets[pos].2, let_ty.or(expected), &prefix, depth - 1);
                }
                if let Some(v) = self.args.get(name) {
                    return Some(v.clone());
                }
                if let Some(sym) = self.resolver.universe.resolve(self.owner.file, name)
                    && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
                {
                    return self.resolver.eval_const_item(sym.owner);
                }
                None
            }
            HirExpr::Path(_) => {
                let path = super::body_path_string(b, e)?;
                if let Some(sym) = self.resolver.universe.resolve(self.owner.file, &path)
                    && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
                {
                    return self.resolver.eval_const_item(sym.owner);
                }
                if let Some((owner_name, variant_name)) = path.rsplit_once("::")
                    && let Ok(ty) = self.resolver.resolve_named_type(
                        self.owner.file,
                        owner_name,
                        &[],
                        &TypeSubst::new(),
                    )
                    && let Some((variant, None)) = self.resolver.types.variant(ty, variant_name)
                {
                    return Some(V::Enum {
                        variant,
                        name: variant_name.to_owned(),
                        payload: None,
                    });
                }
                None
            }
            HirExpr::TokenRef(s, _) => {
                if is_env_preference_token(b, s)
                    && let Some(mask) = self.mask.as_deref_mut()
                {
                    *mask |= PREFERENCE;
                }
                None
            }
            HirExpr::Literal(Literal::Bool(v)) => Some(V::Bool(v)),
            HirExpr::Literal(Literal::Null) => Some(V::Null),
            HirExpr::Literal(Literal::Int(k)) => {
                let n = b.text(k)?.replace('_', "").parse::<i64>().ok()?;
                Some(V::Int(n))
            }
            HirExpr::Literal(Literal::Float(k)) => {
                let v = b.text(k)?.replace('_', "").parse::<f64>().ok()?;
                Some(V::float(v))
            }
            HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k)) => {
                Some(V::String(super::decode_literal_string(b.text(k)?)?))
            }
            HirExpr::Unary { op, expr } => match op {
                UnaryOp::Not => match self.eval(expr, None, lets, depth - 1)? {
                    V::Bool(v) => Some(V::Bool(!v)),
                    _ => None,
                },
                UnaryOp::Negate => match self.eval(expr, None, lets, depth - 1)? {
                    V::Int(v) => v.checked_neg().map(V::Int),
                    V::FloatBits(bits) => Some(V::float(-f64::from_bits(bits))),
                    _ => None,
                },
            },
            HirExpr::Binary { op, lhs, rhs } => match op {
                BinaryOp::Coalesce => {
                    let lhs_ty = self.infer_type(lhs, lets, depth - 1);
                    let rhs_exp = lhs_ty
                        .and_then(|t| self.unwrap_enum(t))
                        .or_else(|| expected.and_then(|t| self.unwrap_enum(t)));
                    let left = self.eval(lhs, expected, lets, depth - 1);
                    if collecting {
                        let _ = self.eval(rhs, rhs_exp, lets, depth - 1);
                        return match left? {
                            V::Null => self.eval(rhs, rhs_exp, lets, depth - 1),
                            value => Some(value),
                        };
                    }
                    match left? {
                        V::Null => self.eval(rhs, rhs_exp, lets, depth - 1),
                        value => Some(value),
                    }
                }
                BinaryOp::And | BinaryOp::Or => {
                    let a = self.eval(lhs, None, lets, depth - 1);
                    if !collecting {
                        if op == BinaryOp::And && a == Some(V::Bool(false)) {
                            return Some(V::Bool(false));
                        }
                        if op == BinaryOp::Or && a == Some(V::Bool(true)) {
                            return Some(V::Bool(true));
                        }
                    }
                    let c = self.eval(rhs, None, lets, depth - 1);
                    match (op, &a, &c) {
                        (BinaryOp::And, Some(V::Bool(false)), _)
                        | (BinaryOp::And, _, Some(V::Bool(false))) => Some(V::Bool(false)),
                        (BinaryOp::Or, Some(V::Bool(true)), _)
                        | (BinaryOp::Or, _, Some(V::Bool(true))) => Some(V::Bool(true)),
                        _ => eval_binary_const(op, a?, c?),
                    }
                }
                BinaryOp::Equal | BinaryOp::NotEqual => {
                    let lhs_ty = self.infer_type(lhs, lets, depth - 1);
                    let rhs_ty = self.infer_type(rhs, lets, depth - 1);
                    let lhs_exp = lhs_ty
                        .and_then(|t| self.unwrap_enum(t))
                        .or_else(|| rhs_ty.and_then(|t| self.unwrap_enum(t)));
                    let rhs_exp = rhs_ty
                        .and_then(|t| self.unwrap_enum(t))
                        .or_else(|| lhs_ty.and_then(|t| self.unwrap_enum(t)));
                    let a = self.eval(lhs, lhs_exp, lets, depth - 1);
                    let c = self.eval(rhs, rhs_exp, lets, depth - 1);
                    let (a, c) = (a?, c?);
                    let eq = match (&a, &c) {
                        (V::Enum { name: x, .. }, V::Enum { name: y, .. }) => x == y,
                        _ => a == c,
                    };
                    Some(V::Bool(if op == BinaryOp::Equal { eq } else { !eq }))
                }
                _ => {
                    let a = self.eval(lhs, None, lets, depth - 1);
                    let c = self.eval(rhs, None, lets, depth - 1);
                    eval_binary_const(op, a?, c?)
                }
            },
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let branch_exp = expected
                    .or_else(|| self.infer_type(then_expr, lets, depth - 1))
                    .or_else(|| self.infer_type(else_expr, lets, depth - 1));
                let condition = self.eval(cond, None, lets, depth - 1);
                if collecting {
                    let a = self.eval(then_expr, branch_exp, lets, depth - 1);
                    let c = self.eval(else_expr, branch_exp, lets, depth - 1);
                    return match condition {
                        Some(V::Bool(true)) => a,
                        Some(V::Bool(false)) => c,
                        _ => a.filter(|v| Some(v) == c.as_ref()),
                    };
                }
                match condition {
                    Some(V::Bool(true)) => self.eval(then_expr, branch_exp, lets, depth - 1),
                    Some(V::Bool(false)) => self.eval(else_expr, branch_exp, lets, depth - 1),
                    _ => {
                        let a = self.eval(then_expr, branch_exp, lets, depth - 1)?;
                        let c = self.eval(else_expr, branch_exp, lets, depth - 1)?;
                        (a == c).then_some(a)
                    }
                }
            }
            HirExpr::Match { input, arms } => {
                let input_ty = self.infer_type(input, lets, depth - 1);
                let scrutinee = self.eval(input, None, lets, depth - 1);
                let arm_list = b.block(arms).unwrap_or_default();
                if collecting {
                    for &st in arm_list {
                        let HirStmt::ValueArm(arm) = st else {
                            continue;
                        };
                        if let Some(&HirStmt::Expr(expr)) = b.block(arm).unwrap_or_default().last()
                        {
                            let _ = self.eval(expr, expected, lets, depth - 1);
                        }
                    }
                }
                let val = scrutinee?;
                for &st in arm_list {
                    let HirStmt::ValueArm(arm) = st else {
                        continue;
                    };
                    let [HirStmt::Pattern(pat), HirStmt::Expr(expr)] =
                        *b.block(arm).unwrap_or_default()
                    else {
                        continue;
                    };
                    let mut bound = BTreeMap::new();
                    if self.match_pattern(pat, &val, input_ty, &mut bound, depth - 1) == Some(true)
                    {
                        if bound.is_empty() {
                            return self.eval(expr, expected, lets, depth - 1);
                        }
                        let mut merged = self.args.clone();
                        merged.extend(bound);
                        let mut nested = PredEval {
                            resolver: self.resolver,
                            owner: self.owner,
                            body: self.body,
                            param_types: self.param_types,
                            args: &merged,
                            bits: self.bits,
                            probing: self.probing,
                            mask: self.mask.as_deref_mut(),
                        };
                        return nested.eval(expr, expected, lets, depth - 1);
                    }
                }
                None
            }
            HirExpr::Block(block) => {
                let mut inner = lets.clone();
                let mut tail = None;
                for &st in b.block(block).unwrap_or_default() {
                    match st {
                        HirStmt::Declare(Declaration::Let, binding) => {
                            if let Some(entry) = let_binding(b, binding) {
                                if collecting {
                                    let let_ty = entry.1.and_then(|h| {
                                        self.resolver
                                            .resolve_hir_type(self.owner, b, h, &TypeSubst::new())
                                            .ok()
                                    });
                                    let _ = self.eval(entry.2, let_ty, &inner, depth - 1);
                                }
                                inner.push(entry);
                            }
                        }
                        HirStmt::Expr(expr) => tail = Some(expr),
                        _ => {}
                    }
                }
                self.eval(tail?, expected, &inner, depth - 1)
            }
            HirExpr::Call { callee, args } => {
                let name = super::body_path_string(b, callee)?;
                let arg_slice = args.get(b.args()).unwrap_or_default();
                if let Some(sym) = self.resolver.universe.resolve(self.owner.file, &name)
                    && sym.kind == ItemKind::Fn
                    && let Some((_, _, fn_body)) = self.resolver.universe.body(sym.owner)
                {
                    let fn_params = extract_fn_params(fn_body);
                    let mut fn_param_types = BTreeMap::new();
                    for p in &fn_params {
                        if let (Some(pname), Some(ty_h)) = (fn_body.text(p.name), p.ty)
                            && let Ok(ty) = self.resolver.resolve_hir_type(
                                sym.owner,
                                fn_body,
                                ty_h,
                                &TypeSubst::new(),
                            )
                        {
                            fn_param_types.insert(pname.to_owned(), ty);
                        }
                    }
                    let mut fn_args = BTreeMap::new();
                    let mut all_known = true;
                    for (idx, arg) in arg_slice.iter().enumerate() {
                        let (param, arg_e) = match *arg {
                            HirArg::Value(expr) => (fn_params.get(idx), expr),
                            HirArg::Named(k, expr) => (
                                fn_params.iter().find(|p| fn_body.text(p.name) == b.text(k)),
                                expr,
                            ),
                            _ => {
                                all_known = false;
                                continue;
                            }
                        };
                        let pname = param.and_then(|p| fn_body.text(p.name));
                        let pty = pname.and_then(|n| fn_param_types.get(n).copied());
                        let val = self.eval(arg_e, pty, lets, depth - 1);
                        match (pname, val) {
                            (Some(n), Some(v)) => {
                                fn_args.insert(n.to_owned(), v);
                            }
                            _ => all_known = false,
                        }
                    }
                    if !all_known && !collecting {
                        return None;
                    }
                    for p in &fn_params {
                        let Some(pname) = fn_body.text(p.name) else {
                            continue;
                        };
                        if !fn_args.contains_key(pname)
                            && let Some(def) = p.default
                        {
                            let pty = fn_param_types.get(pname).copied();
                            let empty = Vec::new();
                            let mut nested = PredEval {
                                resolver: self.resolver,
                                owner: sym.owner,
                                body: fn_body,
                                param_types: &fn_param_types,
                                args: &fn_args,
                                bits: self.bits,
                                probing: self.probing,
                                mask: self.mask.as_deref_mut(),
                            };
                            if let Some(v) = nested.eval(def, pty, &empty, depth - 1) {
                                fn_args.insert(pname.to_owned(), v);
                            } else {
                                all_known = false;
                            }
                        }
                    }
                    let tail = fn_body
                        .block(fn_body.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Expr(expr) => Some(expr),
                            _ => None,
                        })?;
                    let empty = Vec::new();
                    let mut nested = PredEval {
                        resolver: self.resolver,
                        owner: sym.owner,
                        body: fn_body,
                        param_types: &fn_param_types,
                        args: &fn_args,
                        bits: self.bits,
                        probing: self.probing,
                        mask: self.mask.as_deref_mut(),
                    };
                    let out = nested.eval(tail, expected, &empty, depth - 1);
                    return all_known.then_some(out).flatten();
                }
                let mut evaluated = Vec::with_capacity(arg_slice.len());
                let mut all_known = true;
                for arg in arg_slice {
                    let (HirArg::Value(expr) | HirArg::Named(_, expr)) = *arg else {
                        all_known = false;
                        continue;
                    };
                    match self.eval(expr, None, lets, depth - 1) {
                        Some(v) => evaluated.push(v),
                        None => all_known = false,
                    }
                }
                if !all_known {
                    return None;
                }
                match (name.as_str(), evaluated.as_slice()) {
                    ("abs", [V::Int(v)]) => v.checked_abs().map(V::Int),
                    ("abs", [V::FloatBits(bits)]) => Some(V::float(f64::from_bits(*bits).abs())),
                    ("min", [V::Int(a), V::Int(b)]) => Some(V::Int((*a).min(*b))),
                    ("max", [V::Int(a), V::Int(b)]) => Some(V::Int((*a).max(*b))),
                    ("clamp", [V::Int(lo), V::Int(v), V::Int(hi)]) if lo <= hi => {
                        Some(V::Int((*v).clamp(*lo, *hi)))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

fn states(
    resolver: &mut HirResolver<'_>,
    owner: OwnerId,
    skin: &SkinSummary,
    b: &BodyHir,
    guard_lets: &[LetEnv],
    s: &mut StateTable<u32>,
    remaining: &mut usize,
) -> Result<(), String> {
    let mut axes = Vec::new();
    let mut param_types = BTreeMap::new();
    let mut variants = 1u64;
    for p in b.params().values() {
        if is_root_props_param(p) {
            continue;
        }
        let pname = b
            .text(p.name)
            .ok_or_else(|| "missing skin parameter name".to_string())?;
        let ty_h =
            p.ty.ok_or_else(|| format!("unresolved discrete skin parameter {pname}"))?;
        let ty_id = resolver
            .resolve_hir_type(owner, b, ty_h, &TypeSubst::new())
            .map_err(|_| format!("unresolved discrete skin parameter {pname}"))?;
        param_types.insert(pname.to_owned(), ty_id);
        let (inner_ty, nullable) = match resolver.types.get(ty_id) {
            TypeKind::Option(inner) => (*inner, true),
            _ => (ty_id, false),
        };
        let mut values = match resolver.types.get(inner_ty) {
            TypeKind::Primitive(PrimitiveType::Bool) => vec![V::Bool(false), V::Bool(true)],
            TypeKind::Nominal(def)
                if matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum) =>
            {
                if def.members.iter().any(|(_, payload)| payload.is_some()) {
                    return Err(format!(
                        "skin parameter `{pname}` requires a unit enum or Bool"
                    ));
                }
                def.members
                    .iter()
                    .enumerate()
                    .map(|(idx, (n, _))| V::Enum {
                        variant: idx as u16,
                        name: n.clone(),
                        payload: None,
                    })
                    .collect()
            }
            // Continuous parameters feed property expressions without adding a LUT dimension.
            TypeKind::Primitive(_) => continue,
            _ => return Err(format!("unresolved discrete skin parameter {pname}")),
        };
        if nullable {
            values.push(V::Null);
        }
        if values.is_empty() {
            return Err("empty skin parameter domain".into());
        }
        variants = variants.saturating_mul(values.len() as u64);
        axes.push((pname.to_owned(), values));
    }
    if variants > 64 {
        return Err(format!(
            "skin parameter combinations require {variants} variants (limit 64 variants)"
        ));
    }
    let mut args = BTreeMap::new();
    let mut masks = Vec::new();
    let mut cascades = Vec::new();
    for (idx, &(e, parent)) in s.guards.iter().enumerate() {
        let mut mask = 0;
        if !s.otherwise.contains(&idx) {
            PredEval {
                resolver,
                owner,
                body: b,
                param_types: &param_types,
                args: &args,
                bits: 0,
                probing: false,
                mask: Some(&mut mask),
            }
            .eval(e, None, &guard_lets[idx], 64);
        }
        let inherited = parent.map_or(Cascade::default(), |p| cascades[p]);
        let cascade = if s.otherwise.contains(&idx) {
            inherited.otherwise(s.previous[idx].map_or(inherited, |p| cascades[p]))
        } else {
            inherited.child(mask, enabled_only(b, e), preference_override(b, e))
        };
        cascades.push(cascade);
        s.tiers.push(cascade.tier);
        s.auto_disabled_gate.push(cascade.auto_disabled_gate);
        masks.push(mask);
    }
    let full = masks.iter().fold(0, |sum, m| sum | m) & !PREFERENCE;
    s.authored_mask = full;
    s.pseudo_mask = full & !RTL;
    if s.auto_disabled_gate.contains(&true) {
        s.pseudo_mask |= DISABLED;
    }
    let overflow = || {
        let names = axes
            .iter()
            .map(|(n, v)| format!("{n} ({})", v.len()))
            .chain(
                PSEUDO_STATES
                    .iter()
                    .chain([&"rtl"])
                    .filter(|n| pseudo::<u32>(n).unwrap_or(RTL) & full != 0)
                    .map(|n| format!(".{n} (2)")),
            )
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "skin {} exceeds 512 entries after pruning ({} entries before pruning) across {names}",
            skin.name,
            variants << full.count_ones()
        )
    };
    s.axes = axes.iter().map(|(_, v)| v.len() as u16).collect();
    let mut unique = BTreeMap::new();
    let mut active = vec![Some(false); s.guards.len()];
    let mut matched = active.clone();
    for mut variant in 0..variants as usize {
        for (name, vals) in &axes {
            args.insert(name.clone(), vals[variant % vals.len()].clone());
            variant /= vals.len();
        }
        let mut buckets = [(0, 0); 2];
        for disabled in [false, true] {
            if disabled && s.pseudo_mask & DISABLED == 0 {
                buckets[1] = buckets[0];
                break;
            }
            let base = if disabled { DISABLED } else { 0 };
            // A first pass specializes static matches and removes masked branches
            // before enumerating any state combinations or charging the LUT.
            let mut mask = 0u32;
            let mut bits = 0u32;
            let mut probing = true;
            let start = s.entries.len();
            loop {
                *remaining = remaining
                    .checked_sub(s.guards.len() + 1)
                    .ok_or("package predicate budget exceeded")?;
                let mut row = Vec::new();
                for (n, &(e, parent)) in s.guards.iter().enumerate() {
                    let previous = s.previous[n].map_or(Some(false), |p| matched[p]);
                    let outer = parent.map_or(Some(true), |p| active[p]);
                    let mut eval = PredEval {
                        resolver,
                        owner,
                        body: b,
                        param_types: &param_types,
                        args: &args,
                        bits: base | bits,
                        probing,
                        mask: None,
                    };
                    let dynamic = masks[n] & !(DISABLED | PREFERENCE);
                    let condition = if outer == Some(false)
                        || previous == Some(true)
                        || disabled && s.auto_disabled_gate[n]
                    {
                        Some(false)
                    } else if s.otherwise.contains(&n) {
                        Some(true)
                    } else {
                        let v = eval.eval(e, None, &guard_lets[n], 64);
                        if let Some(pat) = s.patterns[n] {
                            let value =
                                v.ok_or("skin match must specialize to a discrete value")?;
                            eval.match_pattern(pat, &value, None, &mut BTreeMap::new(), 64)
                        } else {
                            match v {
                                Some(V::Bool(x)) => Some(x),
                                _ => None,
                            }
                        }
                    };
                    if probing && condition.is_none() {
                        mask |= dynamic;
                    }
                    matched[n] = match (previous, condition) {
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        (Some(false), v) => v,
                        _ => None,
                    };
                    active[n] = match (outer, previous, condition) {
                        (Some(false), _, _) | (_, Some(true), _) | (_, _, Some(false)) => {
                            Some(false)
                        }
                        (Some(true), Some(false), v) => v,
                        _ => None,
                    };
                    if active[n] != Some(false) {
                        row.push((n, active[n].is_none()));
                    }
                }
                if probing {
                    if mask.count_ones() > 9 {
                        return Err(overflow());
                    }
                    probing = false;
                    if mask != 0 {
                        continue;
                    }
                }
                row.sort_by_key(|&(n, _)| s.tiers[n]);
                let next = unique.len() as u16;
                s.entries.push(*unique.entry(row).or_insert(next));
                bits = bits.wrapping_sub(mask) & mask;
                if bits == 0 {
                    break;
                }
            }
            let mut offset = start;
            if disabled {
                let (enabled, at) = buckets[0];
                if mask == 0
                    && let Some(i) = s.entries[at..start]
                        .iter()
                        .position(|v| *v == s.entries[start])
                {
                    offset = at + i;
                    s.entries.truncate(start);
                } else if enabled == mask && s.entries[at..start] == s.entries[start..] {
                    offset = at;
                    s.entries.truncate(start);
                }
            }
            if s.entries.len() > 512 {
                return Err(overflow());
            }
            buckets[usize::from(disabled)] = (mask, offset);
        }
        s.buckets.push(buckets);
    }
    s.rows.resize_with(unique.len(), Vec::new);
    for (row, index) in unique {
        s.rows[usize::from(index)] = row;
    }
    Ok(())
}

/// Computes the set of skins reachable from `root` so unused dependency skins neither
/// consume the shared specialization budget nor fail unrelated packages.
pub(crate) fn reachable_skins(root: PackageId, i: &Inputs) -> BTreeSet<OwnerId> {
    let u = i.universe();
    let mut visited = BTreeSet::new();
    let mut queue = Vec::new();
    let mut skins = BTreeSet::new();

    if let Some(spec) = i.specs.get(&root) {
        for &file in spec.files.keys() {
            if let Some(snap) = i.snapshots.get(&file) {
                for (_, h) in snap.items().items().iter() {
                    if h.import.is_none() {
                        queue.push(OwnerId::new(file, h.key));
                    }
                }
            }
            if let Some(scope) = i.scopes.get(&file) {
                for binding in scope.public_surface.values() {
                    collect_binding_owners(binding, &mut queue);
                }
            }
        }
        if spec.role == crate::PackageRole::App {
            for (&file, snap) in &i.snapshots {
                for (id, h) in snap.items().items().iter() {
                    if matches!(
                        h.key.kind,
                        ItemKind::Context | ItemKind::State | ItemKind::Computed | ItemKind::Keymap
                    ) && (h.key.kind == ItemKind::Keymap
                        || snap.hir().body(id).is_some_and(|b| {
                            b.block(b.root().fields)
                                .unwrap_or_default()
                                .iter()
                                .any(|s| matches!(s, HirStmt::Expr(_)))
                        }))
                    {
                        queue.push(OwnerId::new(file, h.key));
                    }
                    if let Some(body) = snap.hir().body(id) {
                        collect_row_template_targets(&u, file, body, &mut queue);
                    }
                }
            }
        }
    }
    while let Some(owner) = queue.pop() {
        if !visited.insert(owner) {
            continue;
        }
        if owner.local.kind == ItemKind::Skin {
            skins.insert(owner);
        }
        if let Some(contract) = u.component_contract(owner) {
            queue.extend(contract.callees.iter().copied());
        }
        if let Some((_, _, body)) = u.body(owner) {
            for (expr, _) in body.exprs().iter() {
                if let Some(name) = super::body_path_string(body, expr)
                    && let Some(sym) = u.resolve(owner.file, &name)
                    && matches!(
                        sym.kind,
                        ItemKind::Skin
                            | ItemKind::Component
                            | ItemKind::Keyframes
                            | ItemKind::Const
                            | ItemKind::PureAlias
                            | ItemKind::Fn
                    )
                    && !visited.contains(&sym.owner)
                {
                    queue.push(sym.owner);
                }
            }
            for stmt in body.stmts() {
                if let HirStmt::Control(Control::Spread(_), block) = *stmt
                    && let Some(name) = target_name(body, block)
                    && let Some(sym) = u.resolve(owner.file, &name)
                    && !visited.contains(&sym.owner)
                {
                    queue.push(sym.owner);
                }
            }
            collect_row_template_targets(&u, owner.file, body, &mut queue);
        }
    }
    skins
}

/// Extracts all statically-named `row_template` component targets from a HIR body
/// (both node attributes and `row_template` parameter defaults, across ternary/binary/match).
pub(crate) fn row_template_names(b: &BodyHir) -> BTreeSet<String> {
    let mut pending = b
        .attrs()
        .values()
        .iter()
        .filter_map(|a| match *a {
            HirAttr::Property(Some(key), e) if b.text(key) == Some("row_template") => Some(e),
            _ => None,
        })
        .chain(
            b.params()
                .values()
                .iter()
                .filter(|p| b.text(p.name) == Some("row_template"))
                .filter_map(|p| p.default),
        )
        .collect::<Vec<_>>();
    let mut names = BTreeSet::new();
    while let Some(e) = pending.pop() {
        match b.exprs().get(e) {
            Some(&HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) => {
                names.extend(b.text(k).and_then(super::decode_literal_string));
            }
            Some(&HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            }) => pending.extend([then_expr, else_expr]),
            Some(&HirExpr::Binary { lhs, rhs, .. }) => pending.extend([lhs, rhs]),
            Some(&HirExpr::Group(inner)) => pending.push(inner),
            Some(&HirExpr::Match { arms, .. }) => {
                for s in b.block(arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(a) = *s
                        && let Some(HirStmt::Expr(v)) = b.block(a).unwrap_or_default().last()
                    {
                        pending.push(*v);
                    }
                }
            }
            _ => {}
        }
    }
    names
}

fn collect_row_template_targets(
    u: &super::SemaUniverse<'_>,
    file: crate::query::FileId,
    body: &BodyHir,
    out: &mut Vec<OwnerId>,
) {
    for name in row_template_names(body) {
        if let Some(sym) = u.resolve(file, &name)
            && sym.kind == ItemKind::Component
            && let Some((_, _, target_body)) = u.body(sym.owner)
            && super::resolve::extract_type_params(target_body).is_empty()
        {
            out.push(sym.owner);
        }
    }
}

use crate::query::collect_binding_owners;

pub(crate) fn specialize(root: PackageId, i: &Inputs) -> Result<ThemeSkinLut<u32>, QueryError> {
    package::validate(root, i)?;
    let u = i.universe();
    let mut lut = ThemeSkinLut::default();
    let mut themes = vec![None];
    for table in i.tables.values() {
        for (&owner, schema) in &table.tokens {
            lut.tokens.insert(
                (None, owner),
                schema
                    .slots
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.value.clone()?)))
                    .collect(),
            );
        }
        for (&owner, theme) in &table.themes {
            if let Some(schema) = theme.schema_owner {
                lut.tokens
                    .insert((Some(owner), schema), theme.values.clone());
                themes.push(Some(theme));
            }
        }
    }
    let reachable = reachable_skins(root, i);
    let mut remaining = 4_194_304usize;
    for owner in reachable {
        let Some(skin) = i.tables.get(&owner.file).and_then(|t| t.skins.get(&owner)) else {
            continue;
        };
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
        let mut collector = Collector {
            lets: Vec::new(),
            guard_lets: Vec::new(),
            states: &mut s,
            out: &mut styles,
        };
        collector.collect(b, b.root().fields, None, None);
        let guard_lets = collector.guard_lets;
        let mut type_resolver = HirResolver::new(&u);
        states(
            &mut type_resolver,
            owner,
            skin,
            b,
            &guard_lets,
            &mut s,
            &mut remaining,
        )
        .map_err(err)?;
        remaining = remaining
            .checked_sub(
                themes
                    .len()
                    .saturating_mul(styles.len() + 1)
                    .saturating_mul(s.rows.len()),
            )
            .ok_or_else(|| err("package specialization budget exceeded".into()))?;
        styles.sort_by_key(|style| style.guard.map_or(0, |g| s.tiers[g]));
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

impl StateTable<u32> {
    /// Resolve a specialized row after pruning axes that cannot affect this variant.
    pub fn row_for(&self, variant: usize, bits: u32) -> Option<&[(usize, bool)]> {
        let (mut mask, mut offset) = self.buckets.get(variant)?[usize::from(bits & DISABLED != 0)];
        let mut step = 1;
        while mask != 0 {
            let bit = mask.isolate_lowest_one();
            if bit & bits != 0 {
                offset += step;
            }
            step *= 2;
            mask ^= bit;
        }
        self.rows
            .get(usize::from(*self.entries.get(offset)?))
            .map(Vec::as_slice)
    }
}
impl ThemeSkinLut<u32> {
    // Borrow the full specialization at both query entry points. The encoder
    // selects the representation once all owners have been lowered.
    pub(crate) fn freeze_a(&self, _: &Inputs) -> Result<&Self, QueryError> {
        Ok(self)
    }
}
