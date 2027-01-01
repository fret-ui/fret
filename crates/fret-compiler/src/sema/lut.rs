//! Static style values and the variant-major, masked pseudo-state index used by ABI v1.
mod package;
pub(crate) use package::override_target;

use super::{
    ConstValue as V, HirResolver, SkinSummary, TypeId, TypeKind,
    resolve::{is_root_props_param, match_const_pattern},
    types::{NominalKind, PrimitiveType, TypeSubst},
};
use crate::{
    CompilerDiagnostic,
    hir::*,
    model::expr::PSEUDO_STATES,
    query::{Inputs, PackageId, QueryError},
};
use std::{
    borrow::Cow,
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
};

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
    /// Whether each guard contains an implicitly gated interaction atom, in lexical order.
    pub auto_disabled_gate: Vec<bool>,
    pub(crate) authored_mask: u32,
    /// Previous sibling in an exclusive when/match ladder.
    pub previous: Vec<Option<usize>>,
    /// Pattern guard on a match input.
    pub patterns: Vec<Option<Handle<HirPattern>>>,
    /// Terminal else guards have no expression of their own.
    pub otherwise: BTreeSet<usize>,
    /// One entry per parameter. Runtime inputs have cardinality one.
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

type LetEntry = (String, Option<Handle<HirType>>, ExprId);
pub(crate) type LetEnv = Vec<LetEntry>;

pub(super) fn resolve_let(lets: &[LetEntry], name: &str) -> Option<usize> {
    lets.iter().rposition(|(key, _, _)| key == name)
}

/// Resolve an alias in the environment visible before its own declaration.
pub(crate) fn guard_operand(
    b: &BodyHir,
    mut e: ExprId,
    lets: &[LetEntry],
    mut end: usize,
) -> (ExprId, usize) {
    loop {
        e = super::unwrap_group(b, e);
        let Some(&HirExpr::Ident(sym)) = b.exprs().get(e) else {
            return (e, end);
        };
        let Some(pos) = b.text(sym).and_then(|name| resolve_let(&lets[..end], name)) else {
            return (e, end);
        };
        e = lets[pos].2;
        end = pos;
    }
}
fn bool_operand(b: &BodyHir, mut e: ExprId, lets: &[LetEntry], mut end: usize) -> Option<bool> {
    let mut inverted = false;
    loop {
        (e, end) = guard_operand(b, e, lets, end);
        match b.exprs().get(e)? {
            HirExpr::Literal(Literal::Bool(v)) => return Some(*v ^ inverted),
            HirExpr::Unary {
                op: UnaryOp::Not,
                expr,
            } => {
                e = *expr;
                inverted = !inverted;
            }
            _ => return None,
        }
    }
}

fn target_name(b: &BodyHir, block: Block) -> Option<String> {
    b.block(block)?.iter().find_map(|st| match *st {
        HirStmt::Label(n) | HirStmt::Binder(n) => b.text(n).map(str::to_owned),
        HirStmt::Expr(e) => super::body_path_string(b, e),
        _ => None,
    })
}

pub(crate) fn let_binding(
    b: &BodyHir,
    binding: Block,
) -> Option<(String, Option<Handle<HirType>>, ExprId)> {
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
        type Part = Option<std::rc::Rc<str>>;
        enum Task {
            Block(Block, Part, Option<usize>),
            Stmt(HirStmt, Part, Option<usize>),
            Exit(usize),
            Guard(
                ExprId,
                bool,
                Block,
                Option<Handle<HirPattern>>,
                bool,
                Part,
                Option<usize>,
            ),
            Previous(usize),
        }
        let mut work = vec![Task::Block(block, part.map(Into::into), parent)];
        let mut previous = None;
        while let Some(task) = work.pop() {
            let (stmt, part_name, parent) = match task {
                Task::Block(block, part, parent) => {
                    work.push(Task::Exit(self.lets.len()));
                    work.extend(
                        b.block(block)
                            .unwrap_or_default()
                            .iter()
                            .rev()
                            .map(|&s| Task::Stmt(s, part.clone(), parent)),
                    );
                    continue;
                }
                Task::Exit(saved) => {
                    self.lets.truncate(saved);
                    continue;
                }
                Task::Previous(index) => {
                    previous = Some(index);
                    continue;
                }
                Task::Guard(condition, otherwise, effects, pattern, first, part, parent) => {
                    let index = self.states.guards.len();
                    if otherwise {
                        self.states.otherwise.insert(index);
                    }
                    self.states.guards.push((condition, parent));
                    self.states
                        .previous
                        .push(if first { None } else { previous });
                    self.states.patterns.push(pattern);
                    self.guard_lets.push(self.lets.clone());
                    work.push(Task::Previous(index));
                    work.push(Task::Block(effects, part, Some(index)));
                    continue;
                }
                Task::Stmt(stmt, part, parent) => (stmt, part, parent),
            };
            let part = part_name.as_deref();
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
                        let start = work.len();
                        for (condition, effects) in super::rule_branches(b, rule) {
                            work.push(Task::Guard(
                                condition.unwrap_or(rule.condition),
                                condition.is_none(),
                                effects,
                                None,
                                work.len() == start,
                                part_name.clone(),
                                parent,
                            ));
                        }
                        work[start..].reverse();
                    }
                }
                HirStmt::SkinMatch(id) => {
                    if let Some(m) = b.skin_matches().get(id) {
                        let start = work.len();
                        for arm in super::rule_blocks(b, stmt) {
                            let pat = b.block(arm).unwrap_or_default().iter().find_map(|s| {
                                if let HirStmt::Pattern(p) = *s {
                                    Some(p)
                                } else {
                                    None
                                }
                            });
                            work.push(Task::Guard(
                                m.input,
                                false,
                                arm,
                                pat,
                                work.len() == start,
                                part_name.clone(),
                                parent,
                            ));
                        }
                        work[start..].reverse();
                    }
                }
                HirStmt::Control(Control::Part, p) => {
                    let name = target_name(b, p);
                    work.push(Task::Block(p, name.map(Into::into), parent));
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
                    for &inner in b.block(fields).unwrap_or_default().iter().rev() {
                        if let HirStmt::Control(Control::Scope, scope) = inner {
                            work.push(Task::Block(scope, name.as_deref().map(Into::into), parent));
                        }
                    }
                }
                HirStmt::Control(Control::Scope, inner) => {
                    work.push(Task::Block(inner, part_name, parent));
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
                        work.push(Task::Block(skin.effects, part_name, parent));
                    }
                }
                _ => {}
            }
        }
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
// Only positive disabled predicates promote a guard to the disabled tier.
pub(crate) fn enabled_only(b: &BodyHir, e: ExprId, lets: &[LetEntry]) -> bool {
    !positive_atom(b, e, lets, |b, id| match b.exprs().get(id) {
        Some(HirExpr::Field { field, .. }) if b.state_receiver(id).is_some() => {
            b.text(*field) == Some("disabled")
        }
        _ => super::dot_member_name(b, id) == Some("disabled"),
    })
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
        Some(HirExpr::Field { field, .. }) if b.state_receiver(id).is_some() => {
            matches!(b.text(*field), Some("high_contrast" | "reduced_motion"))
        }
        Some(HirExpr::TokenRef(s, _)) => is_env_preference_token(b, *s),
        _ => false,
    }
}

// Only positive preference overrides (`.high_contrast`, `.reduced_motion`,
// `$env.prefers_*`) enter Tier 3. Negated opt-outs such as `!.high_contrast`
// keep their normal semantic tier so they cannot override later Tier 1/2 rules.
pub(crate) fn preference_override(b: &BodyHir, e: ExprId, lets: &[LetEntry]) -> bool {
    positive_atom(b, e, lets, is_preference_leaf)
}
fn positive_atom(
    b: &BodyHir,
    e: ExprId,
    lets: &[LetEntry],
    leaf: fn(&BodyHir, ExprId) -> bool,
) -> bool {
    let mut pending = vec![(e, false, lets.len())];
    let mut visited = BTreeSet::new();
    while let Some((e, negated, len)) = pending.pop() {
        if !visited.insert((e, negated, len)) {
            continue;
        }
        let id = super::unwrap_group(b, e);
        if leaf(b, id) {
            if !negated {
                return true;
            }
            continue;
        }
        match b.exprs().get(id) {
            Some(&HirExpr::Ident(sym)) => {
                if let Some(pos) = b.text(sym).and_then(|name| resolve_let(&lets[..len], name)) {
                    pending.push((lets[pos].2, negated, pos));
                }
            }
            Some(&HirExpr::Unary {
                op: UnaryOp::Not,
                expr,
            }) => pending.push((expr, !negated, len)),
            Some(&HirExpr::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                lhs,
                rhs,
            }) => pending.extend([(rhs, negated, len), (lhs, negated, len)]),
            Some(&HirExpr::Binary {
                op: op @ (BinaryOp::Equal | BinaryOp::NotEqual),
                lhs,
                rhs,
            }) => {
                let bool_lit = |x| bool_operand(b, x, lets, len);
                if let Some(v) = bool_lit(rhs) {
                    pending.push((lhs, negated ^ (v == (op == BinaryOp::NotEqual)), len))
                } else if let Some(v) = bool_lit(lhs) {
                    pending.push((rhs, negated ^ (v == (op == BinaryOp::NotEqual)), len))
                } else {
                    pending.extend([(rhs, false, len), (lhs, false, len)])
                }
            }
            Some(&HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            }) => pending.extend([
                (else_expr, negated, len),
                (then_expr, negated, len),
                (cond, false, len),
            ]),
            _ => {}
        }
    }
    false
}

const DISABLED: u32 = fret_loader::PseudoStateMask::DISABLED;
// Only transient interaction states are implicitly suppressed while disabled.
// Persistent model, validation, disclosure, lifecycle, and structural states
// (such as .checked, .indeterminate, .selected, .invalid, .open, .first_item)
// remain active under .disabled while Tier 2 `when .disabled` rules win on
// overlapping properties.
/// Pseudo-state reads subject to implicit disabled gating.
pub(crate) const TRANSIENT_INTERACTIVE: u32 = fret_loader::PseudoStateMask::HOVERED
    | fret_loader::PseudoStateMask::ACTIVE
    | fret_loader::PseudoStateMask::FOCUSED
    | fret_loader::PseudoStateMask::FOCUS_VISIBLE
    | fret_loader::PseudoStateMask::FOCUS_WITHIN
    | fret_loader::PseudoStateMask::FOCUS_VISIBLE_WITHIN
    | fret_loader::PseudoStateMask::DRAG_OVER
    | fret_loader::PseudoStateMask::DRAGGING
    | fret_loader::PseudoStateMask::RESIZING;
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
        let explicit_disabled = self.explicit_disabled || mask & DISABLED != 0;
        let interactive = mask & TRANSIENT_INTERACTIVE != 0;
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
            auto_disabled_gate: !explicit_disabled && interactive,
        }
    }
    pub fn otherwise(self, previous: Self) -> Self {
        Self {
            tier: previous.tier.max(self.tier),
            ..self
        }
    }
}

/// A probe fixes the disabled bucket but leaves the other axes unknown.
/// During mask collection even unselected branches contribute dependencies.
#[derive(Clone)]
pub(super) struct Predicate<'a> {
    // An unknown lexical binding still hides skin lets and parameters.
    pub(super) locals: BTreeMap<String, Option<V>>,
    pub(super) args: Cow<'a, BTreeMap<String, V>>,
    pub(super) param_types: Cow<'a, BTreeMap<String, TypeId>>,
    pub(super) lets: Cow<'a, LetEnv>,
    bits: u32,
    probing: bool,
    gate_transient: bool,
    mask: Option<&'a Cell<u32>>,
}

impl Predicate<'_> {
    pub(super) fn function_scope(&self) -> Self {
        Self {
            locals: Default::default(),
            args: Default::default(),
            param_types: Default::default(),
            lets: Default::default(),
            bits: self.bits,
            probing: self.probing,
            gate_transient: self.gate_transient,
            mask: self.mask,
        }
    }
    pub(super) fn collecting(&self) -> bool {
        self.mask.is_some()
    }
    fn observe(&self, bit: u32) {
        if let Some(mask) = self.mask {
            mask.set(mask.get() | bit);
        }
    }
    pub(super) fn token(&self, body: &BodyHir, path: Slice<Symbol>) {
        if is_env_preference_token(body, path) {
            self.observe(PREFERENCE);
        }
    }
    pub(super) fn member(&self, name: &str) -> Option<V> {
        if let Some(bit) = pseudo::<u32>(name).or((name == "rtl").then_some(RTL)) {
            self.observe(bit);
            if self.gate_transient && bit & TRANSIENT_INTERACTIVE != 0 {
                return Some(V::Bool(false));
            }
            return (!self.probing || bit == DISABLED).then_some(V::Bool(self.bits & bit != 0));
        }
        if matches!(name, "high_contrast" | "reduced_motion") {
            self.observe(PREFERENCE);
            return None;
        }
        Some(V::Enum {
            variant: 0,
            name: name.into(),
            payload: None,
        })
    }
    pub(super) fn infer(
        &self,
        resolver: &mut HirResolver<'_>,
        owner: OwnerId,
        body: &BodyHir,
        id: ExprId,
    ) -> Option<TypeId> {
        PredicateTypes {
            resolver,
            owner,
            body,
            param_types: &self.param_types,
            locals: &self.locals,
        }
        .infer_type(id, &self.lets, 64)
    }
}

/// Mod guards share LUT alias resolution and per-atom disabled gating.
pub(super) struct MotionGuard {
    pub owner: OwnerId,
    pub expr: ExprId,
    pub lets: LetEnv,
    pub cascade: Cascade,
}
impl MotionGuard {
    pub fn evaluate(
        &self,
        resolver: &mut HirResolver<'_>,
        b: &BodyHir,
        bits: u32,
        mask: Option<&Cell<u32>>,
    ) -> Option<bool> {
        let probe = Predicate {
            locals: Default::default(),
            args: Default::default(),
            param_types: Cow::Owned(
                b.params()
                    .values()
                    .iter()
                    .filter_map(|p| Some((b.text(p.name)?.to_owned(), resolver.types.unknown())))
                    .collect(),
            ),
            lets: Cow::Borrowed(&self.lets),
            bits,
            probing: false,
            gate_transient: mask.is_none()
                && bits & DISABLED != 0
                && self.cascade.auto_disabled_gate,
            mask,
        };
        match resolver.eval_predicate(self.owner, b, self.expr, probe) {
            Some(V::Bool(value)) => Some(value),
            _ => None,
        }
    }
    pub fn collect(&mut self, resolver: &mut HirResolver<'_>, b: &BodyHir) -> u32 {
        let mask = Cell::new(0);
        self.evaluate(resolver, b, 0, Some(&mask));
        self.cascade = self.cascade.child(
            mask.get(),
            enabled_only(b, self.expr, &self.lets),
            preference_override(b, self.expr, &self.lets),
        );
        (mask.get() & !PREFERENCE)
            | if self.cascade.auto_disabled_gate {
                DISABLED
            } else {
                0
            }
    }
}

struct PredicateTypes<'a, 'u> {
    resolver: &'a mut HirResolver<'u>,
    owner: OwnerId,
    body: &'a BodyHir,
    param_types: &'a BTreeMap<String, TypeId>,
    locals: &'a BTreeMap<String, Option<V>>,
}
impl PredicateTypes<'_, '_> {
    fn unwrap_option(&self, ty: TypeId) -> TypeId {
        match self.resolver.types.get(ty) {
            TypeKind::Option(inner) => *inner,
            _ => ty,
        }
    }

    fn infer_type(&mut self, e: ExprId, lets: &LetEnv, depth: u8) -> Option<TypeId> {
        // Candidates are tried left to right. A coalesce strips one option
        // only when its left candidate succeeds.
        let b = self.body;
        let mut scopes = Vec::<LetEnv>::new();
        let mut work = vec![(e, depth, 0usize, lets.len(), 0u8)];
        while let Some((e, depth, scope, len, unwrap)) = work.pop() {
            if depth == 0 {
                continue;
            }
            let env = if scope == 0 { lets } else { &scopes[scope - 1] };
            let env = &env[..len];
            let Some(&expr) = b.exprs().get(e) else {
                continue;
            };
            let mut ty = match expr {
                HirExpr::Group(id) => {
                    work.push((id, depth - 1, scope, len, unwrap));
                    continue;
                }
                // Do not infer an outer enum for a shadowing pattern binder.
                HirExpr::Ident(n)
                    if scope == 0 && len == lets.len() && self.locals.contains_key(b.text(n)?) =>
                {
                    continue;
                }
                HirExpr::Ident(n) if env.iter().any(|(k, _, _)| Some(k.as_str()) == b.text(n)) => {
                    let pos = env
                        .iter()
                        .rposition(|(k, _, _)| Some(k.as_str()) == b.text(n))?;
                    if let Some(h) = env[pos].1
                        && let Ok(t) =
                            self.resolver
                                .resolve_hir_type(self.owner, b, h, &TypeSubst::new())
                    {
                        t
                    } else {
                        work.push((env[pos].2, depth - 1, scope, pos, unwrap));
                        continue;
                    }
                }
                HirExpr::Binary {
                    op: BinaryOp::Coalesce,
                    lhs,
                    rhs,
                } => {
                    work.push((rhs, depth - 1, scope, len, unwrap));
                    work.push((lhs, depth - 1, scope, len, unwrap + 1));
                    continue;
                }
                HirExpr::Ternary {
                    then_expr,
                    else_expr,
                    ..
                } => {
                    work.push((else_expr, depth - 1, scope, len, unwrap));
                    work.push((then_expr, depth - 1, scope, len, unwrap));
                    continue;
                }
                HirExpr::Match { arms, .. } => {
                    for &s in b.block(arms).unwrap_or_default().iter().rev() {
                        if let HirStmt::ValueArm(arm) = s
                            && let Some(&HirStmt::Expr(id)) =
                                b.block(arm).unwrap_or_default().last()
                        {
                            work.push((id, depth - 1, scope, len, unwrap));
                        }
                    }
                    continue;
                }
                HirExpr::Block(block) => {
                    let mut inner = env.to_vec();
                    let mut tail = None;
                    for &s in b.block(block).unwrap_or_default() {
                        match s {
                            HirStmt::Declare(Declaration::Let, binding) => {
                                inner.extend(let_binding(b, binding))
                            }
                            HirStmt::Expr(id) => tail = Some(id),
                            _ => {}
                        }
                    }
                    if let Some(id) = tail {
                        work.push((id, depth - 1, scopes.len() + 1, inner.len(), unwrap));
                        scopes.push(inner);
                    }
                    continue;
                }
                _ => {
                    let Some(t) = self.infer_leaf(e) else {
                        continue;
                    };
                    t
                }
            };
            for _ in 0..unwrap {
                ty = self.unwrap_option(ty);
            }
            return Some(ty);
        }
        None
    }
    fn infer_leaf(&mut self, e: ExprId) -> Option<TypeId> {
        let b = self.body;
        match *b.exprs().get(e)? {
            HirExpr::Ident(n) if self.param_types.contains_key(b.text(n)?) => {
                self.param_types.get(b.text(n)?).copied()
            }
            HirExpr::Ident(_) | HirExpr::Path(_) | HirExpr::Call { .. } => {
                self.resolver.declared_value_type(self.owner, b, e)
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
    s.axes.clear();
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
                        "skin parameter `{pname}` requires a unit enum or Bool because payloads cannot form a finite lookup axis"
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
            // Keep every slot in declaration order. Only discrete inputs
            // participate in specialization and contribute to the product.
            TypeKind::Primitive(_) | TypeKind::KeyedTable(..) => {
                s.axes.push(1);
                continue;
            }
            _ => return Err(format!("unresolved discrete skin parameter {pname}")),
        };
        if nullable {
            values.push(V::Null);
        }
        if values.is_empty() {
            return Err("empty skin parameter domain".into());
        }
        variants = variants.saturating_mul(values.len() as u64);
        s.axes.push(values.len() as u16);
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
        let mask = Cell::new(0);
        if !s.otherwise.contains(&idx) {
            resolver.eval_predicate(
                owner,
                b,
                e,
                Predicate {
                    param_types: Cow::Borrowed(&param_types),
                    locals: Default::default(),
                    args: Cow::Borrowed(&args),
                    lets: Cow::Borrowed(&guard_lets[idx]),
                    bits: 0,
                    probing: false,
                    gate_transient: false,
                    mask: Some(&mask),
                },
            );
        }
        let mask = mask.get();
        let inherited = parent.map_or(Cascade::default(), |p| cascades[p]);
        let cascade = if s.otherwise.contains(&idx) {
            inherited.otherwise(s.previous[idx].map_or(inherited, |p| cascades[p]))
        } else {
            inherited.child(
                mask,
                enabled_only(b, e, &guard_lets[idx]),
                preference_override(b, e, &guard_lets[idx]),
            )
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
                    let gated = disabled && !cascades[n].explicit_disabled;
                    let dynamic = masks[n]
                        & !(DISABLED | PREFERENCE | if gated { TRANSIENT_INTERACTIVE } else { 0 });
                    let condition = if outer == Some(false) || previous == Some(true) {
                        Some(false)
                    } else if s.otherwise.contains(&n) {
                        Some(true)
                    } else {
                        let v = resolver.eval_predicate(
                            owner,
                            b,
                            e,
                            Predicate {
                                param_types: Cow::Borrowed(&param_types),
                                locals: Default::default(),
                                args: Cow::Borrowed(&args),
                                lets: Cow::Borrowed(&guard_lets[n]),
                                bits: base | bits,
                                probing,
                                gate_transient: gated,
                                mask: None,
                            },
                        );
                        if let Some(pat) = s.patterns[n] {
                            let value =
                                v.ok_or("skin match must specialize to a discrete value")?;
                            match_const_pattern(b, pat, &value, None, &mut BTreeMap::new())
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

// Scan the complete statement arena, including parts and unreachable match arms.
// A grey vertex is always on the current path, so diagnostics include the cycle.
fn check_spread_graph(i: &Inputs) -> Result<(), QueryError> {
    let u = i.universe();
    let mut done = BTreeSet::new();
    let mut active = BTreeMap::new();
    let mut path = Vec::new();
    for &root in i.tables.values().flat_map(|t| t.skins.keys()) {
        let mut work = vec![(root, false)];
        while let Some((owner, exit)) = work.pop() {
            if exit {
                done.insert(owner);
                active.remove(&owner);
                path.pop();
                continue;
            }
            if done.contains(&owner) {
                continue;
            }
            let Some((snap, _, body)) = u.body(owner) else {
                continue;
            };
            if let Some(&start) = active.get(&owner) {
                path.push(owner);
                let names = path[start..]
                    .iter()
                    .filter_map(|o: &OwnerId| {
                        i.tables.get(&o.file)?.skins.get(o).map(|s| s.name.as_str())
                    })
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(QueryError::PackageLoad(vec![CompilerDiagnostic::error(
                    "E416",
                    u.path(owner.file),
                    super::owner_span(snap, owner),
                    format!("cyclic skin spread: {names}"),
                )]));
            }
            active.insert(owner, path.len());
            path.push(owner);
            work.push((owner, true));
            for &stmt in body.stmts().iter().rev() {
                if let HirStmt::Control(Control::Spread(_), block) = stmt
                    && let Some(name) = target_name(body, block)
                    && let Some(sym) = u.resolve(owner.file, &name)
                    && sym.kind == ItemKind::Skin
                {
                    work.push((sym.owner, false));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn specialize(root: PackageId, i: &Inputs) -> Result<ThemeSkinLut<u32>, QueryError> {
    check_spread_graph(i)?;
    package::validate(root, i)?;
    let u = i.universe();
    let mut lut = ThemeSkinLut::default();
    let mut themes = vec![None];
    for table in i.tables.values() {
        for (&owner, schema) in &table.tokens {
            lut.tokens.insert(
                (None, owner),
                crate::collect_btree_map(
                    schema
                        .slots
                        .iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.value.clone()?))),
                ),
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
            ).with_suggestion("Use Bool or an enum without payloads for each skin lookup axis. Split independent variants into separate skins to reduce the table size.")])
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

#[test]
fn block_bindings_shadow_skin_lets_and_parameters_during_probing() {
    // Pure blocks are function bodies in source. Evaluate that same HIR under
    // a skin scope so both the outer let and the parameter can be varied.
    for (outer, init, expected) in [
        (true, "false", Some(V::Bool(false))),
        (false, ".hover", None),
    ] {
        let mut fs = crate::MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
        );
        fs.insert_text(
            "app/main.fret",
            format!(
                "@fret(1)\nfn read(flag: Bool = {outer}) -> Bool {{ let flag = {init}; flag }}\n"
            ),
        );
        let (inputs, _) = crate::query::QueryDb::editor_inputs(&fs, "app").unwrap();
        let (&file, snapshot) = inputs.snapshots.iter().next().unwrap();
        let (item, header) = snapshot.items().items().iter().next().unwrap();
        let owner = OwnerId::new(file, header.key);
        let body = snapshot.hir().body(item).unwrap();
        let default = body.params().values()[0].default.unwrap();
        let (block, _) = body
            .exprs()
            .iter()
            .find(|(_, e)| matches!(e, HirExpr::Block(_)))
            .unwrap();
        let universe = inputs.universe();
        for lets in [vec![], vec![("flag".into(), None, default)]] {
            let probe = Predicate {
                locals: Default::default(),
                args: Cow::Owned(BTreeMap::from([("flag".into(), V::Bool(outer))])),
                param_types: Default::default(),
                lets: Cow::Owned(lets),
                bits: 0,
                probing: true,
                gate_transient: false,
                mask: None,
            };
            assert_eq!(
                HirResolver::new(&universe).eval_predicate(owner, body, block, probe),
                expected,
                "{init}"
            );
        }
    }
}

#[test]
fn collection_visits_later_operands_and_arms_even_for_unknown_inputs() {
    let mut fs = crate::MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
    );
    fs.insert_text(
        "app/main.fret",
        r#"@fret(1)
skin Badge(count: Int) {
    when (match (count, .rtl) {
        (0, _) => [count > 0, .disabled][1],
        (1, _) => f"{count}{.high_contrast}" == "1true",
        _ => ({ a: count, b: .hover }).b,
    }) { opacity: 0.5 }
}"#,
    );
    let (inputs, _) = crate::query::QueryDb::editor_inputs(&fs, "app").unwrap();
    let (&file, snapshot) = inputs.snapshots.iter().next().unwrap();
    let (item, header) = snapshot.items().items().iter().next().unwrap();
    let owner = OwnerId::new(file, header.key);
    let body = snapshot.hir().body(item).unwrap();
    let mask = Cell::new(0);
    let probe = Predicate {
        locals: Default::default(),
        args: Default::default(),
        param_types: Default::default(),
        lets: Default::default(),
        bits: 0,
        probing: false,
        gate_transient: false,
        mask: Some(&mask),
    };
    let universe = inputs.universe();
    let guard = body.rules().values()[0].condition;
    HirResolver::new(&universe).eval_predicate(owner, body, guard, probe);
    assert_eq!(
        mask.get(),
        RTL | PREFERENCE | DISABLED | fret_loader::PseudoStateMask::HOVERED
    );
}
