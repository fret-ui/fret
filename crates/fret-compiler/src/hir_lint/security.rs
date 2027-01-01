//! Type ergonomics and dead-branch checks use the precomputed expression types.
use super::*;
impl Walk<'_> {
    pub(super) fn security(&mut self, r: &mut HirResolver<'_>) {
        let b = self.b;
        let Some(typed) = self.inputs.typed.get(&self.owner) else {
            return;
        };
        let mut channels = std::collections::BTreeSet::new();
        for attr in b.attrs().values() {
            if let HirAttr::Binding(_, BindOp::Forward, items) = *attr {
                for s in b.block(items).unwrap_or_default() {
                    if let HirStmt::Expr(e) = *s {
                        channels.insert(e);
                    }
                }
            }
        }
        let primitive = |e| typed.types.as_primitive(typed.expr_type(e)?);
        let nonnull = |e| {
            typed
                .expr_type(e)
                .is_some_and(|ty| !typed.types.is_option(ty) && !typed.types.is_indeterminate(ty))
        };
        self.precision(typed, r);
        let locals = local_bindings(b, typed);
        self.secret_sinks(typed, &locals, r);
        self.lookup_bounds(typed, &locals, r);
        for (id, &e) in b.exprs().iter() {
            let redundant = match e {
                HirExpr::Binary {
                    op: BinaryOp::Coalesce,
                    lhs,
                    ..
                } if !channels.contains(&id) && nonnull(lhs) => Some("left operand cannot be null"),
                HirExpr::Field {
                    base,
                    optional: true,
                    ..
                } if nonnull(base) => Some("receiver cannot be null"),
                HirExpr::Index {
                    base,
                    optional: true,
                    ..
                } if nonnull(base) => Some("list cannot be null"),
                _ => None,
            };
            if let Some(msg) = redundant {
                self.lint(id, "redundant_coalesce_or_opt_chain", msg);
            }
        }
        for stmt in b.stmts() {
            if let HirStmt::Control(Control::Match, arms) = *stmt {
                let input = b
                    .block(arms)
                    .and_then(|s| s.first())
                    .and_then(|s| match *s {
                        HirStmt::Expr(e) => primitive(e),
                        _ => None,
                    });
                self.arms(arms, input == Some(sema::types::PrimitiveType::Bool));
            }
        }
        for expr in b.exprs().values() {
            if let HirExpr::Match { arms, input } = *expr {
                self.arms(
                    arms,
                    primitive(input) == Some(sema::types::PrimitiveType::Bool),
                );
            }
        }
    }
    fn arms(&mut self, arms: Block, is_bool: bool) {
        let b = self.b;
        let mut seen = std::collections::BTreeSet::new();
        let mut variants = std::collections::BTreeSet::new();
        let mut bools = [false; 2];
        let mut complete = false;
        for &stmt in b.block(arms).unwrap_or_default() {
            let (HirStmt::Control(Control::Arm, arm) | HirStmt::ValueArm(arm)) = stmt else {
                continue;
            };
            let mut pending = patterns(b, arm).rev().collect::<Vec<_>>();
            while let Some(p) = pending.pop() {
                let Some(&pattern) = b.patterns().get(p) else {
                    continue;
                };
                if let HirPattern::Alternative(block) = pattern {
                    pending.extend(patterns(b, block).rev());
                    continue;
                }
                let mut covered = complete;
                if let Some(key) = pattern_key(b, p) {
                    covered |= !seen.insert(key);
                }
                match pattern {
                    HirPattern::Bind(_) => complete = true,
                    HirPattern::Literal(Literal::Bool(v), _) => {
                        if v {
                            bools[1] = true;
                        } else {
                            bools[0] = true;
                        }
                        complete |= is_bool && bools == [true; 2];
                    }
                    HirPattern::Variant(path, payload, _) => {
                        if let Some(name) = variant_name(b, path) {
                            covered |= variants.contains(&name);
                            if patterns(b, payload).all(|p| wildcard(b, p)) {
                                variants.insert(name);
                            }
                        }
                    }
                    _ => {}
                }
                if covered {
                    self.lint(
                        p,
                        "unreachable_match_arm",
                        "an earlier pattern already covers this arm",
                    );
                }
            }
        }
    }
}

fn patterns(b: &BodyHir, block: Block) -> impl DoubleEndedIterator<Item = Handle<HirPattern>> + '_ {
    b.block(block)
        .unwrap_or_default()
        .iter()
        .filter_map(|s| match *s {
            HirStmt::Pattern(p) => Some(p),
            _ => None,
        })
}
fn wildcard(b: &BodyHir, mut id: Handle<HirPattern>) -> bool {
    while let Some(HirPattern::Named(_, p)) = b.patterns().get(id) {
        id = *p;
    }
    matches!(
        b.patterns().get(id),
        Some(HirPattern::Bind(_) | HirPattern::Rest)
    )
}
fn variant_name(b: &BodyHir, path: ExprId) -> Option<String> {
    let name = sema::dot_member_name(b, path)
        .map(str::to_owned)
        .or_else(|| sema::body_path_string(b, path))?;
    Some(name.rsplit("::").next()?.to_owned())
}
#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum PatternKey {
    Any,
    Literal(String),
    Tuple(usize),
    Variant(String, usize),
    Named(String),
}
// Prefix order with arities keeps comparison and destruction stack independent.
fn pattern_key(b: &BodyHir, id: Handle<HirPattern>) -> Option<Vec<PatternKey>> {
    let mut key = Vec::new();
    let mut work = vec![id];
    while let Some(id) = work.pop() {
        key.push(match *b.patterns().get(id)? {
            HirPattern::Bind(_) | HirPattern::Rest => PatternKey::Any,
            HirPattern::Named(k, p) => {
                work.push(p);
                PatternKey::Named(b.text(k)?.into())
            }
            HirPattern::Tuple(a) => {
                let start = work.len();
                work.extend(patterns(b, a).rev());
                PatternKey::Tuple(work.len() - start)
            }
            HirPattern::Variant(path, a, _) => {
                let start = work.len();
                work.extend(patterns(b, a).rev());
                PatternKey::Variant(variant_name(b, path)?, work.len() - start)
            }
            HirPattern::Literal(l, negative) => PatternKey::Literal(match l {
                Literal::Bool(v) => v.to_string(),
                Literal::Null => "null".into(),
                Literal::Str(k) | Literal::RawStr(k) => {
                    format!("str:{}", sema::decode_literal_string(b.text(k)?)?)
                }
                Literal::Int(k)
                | Literal::U64(k)
                | Literal::Float(k)
                | Literal::Length(k)
                | Literal::Color(k) => format!("{negative}:{}", b.text(k)?.replace('_', "")),
            }),
            _ => return None,
        });
    }
    Some(key)
}

const PRECISION: &str = "int_to_number_precision_loss";
const LOSS: &str = "integer outside the exact range of Number (±2^53) may round during promotion";
fn large(b: &BodyHir, k: Symbol) -> bool {
    b.text(k)
        .and_then(|s| s.replace('_', "").parse::<u128>().ok())
        .is_some_and(|n| n > 1 << 53)
}
impl Walk<'_> {
    fn precision(&mut self, t: &sema::TypedBody, resolver: &HirResolver<'_>) {
        let b = self.b;
        let number = |e: ExprId| {
            t.expr_type(e).is_some_and(|ty| {
                !t.types.is_option(ty)
                    && t.types.as_primitive(ty) == Some(sema::types::PrimitiveType::Number)
            })
        };
        let mut work = Vec::new();
        for stmt in b.stmts() {
            if let HirStmt::Declare(
                Declaration::Let | Declaration::State | Declaration::Computed,
                a,
            ) = *stmt
                && let Some(e) = result(b, a)
                && number_type(b, a)
            {
                work.push(e)
            }
        }
        for (id, e) in b.exprs().iter() {
            if number(id) {
                work.push(id)
            }
            match *e {
                HirExpr::Match { input, arms } if number(input) => {
                    for s in b.block(arms).unwrap_or_default() {
                        if let HirStmt::ValueArm(a) = *s {
                            for stmt in b.block(a).unwrap_or_default() {
                                if let HirStmt::Pattern(p) = *stmt
                                    && let Some(&HirPattern::Literal(Literal::Int(k), _)) =
                                        b.patterns().get(p)
                                    && large(b, k)
                                {
                                    self.lint(p, PRECISION, LOSS);
                                }
                            }
                        }
                    }
                }
                HirExpr::Call { callee, args } => {
                    let name = sema::body_path_string(b, callee).unwrap_or_default();
                    let args = args.get(b.args()).unwrap_or_default();
                    if name == "oklch"
                        || resolver
                            .universe
                            .math_intrinsic(self.owner.file, &name)
                            .is_some()
                    {
                        work.extend(args.iter().filter_map(arg_value));
                    }
                    if name == "clamp"
                        && let [lo, _, hi] = args
                    {
                        let integer = |a: &HirArg| match *b.exprs().get(arg_value(a)?)? {
                            HirExpr::Literal(Literal::Int(k)) => {
                                b.text(k)?.replace('_', "").parse::<i128>().ok()
                            }
                            _ => None,
                        };
                        if integer(lo).zip(integer(hi)).is_some_and(|(l, h)| l > h) {
                            self.report.diagnostics.push(Diagnostic::error(
                                "E215",
                                self.path,
                                sema::checked_span(self.snapshot, self.owner, id),
                                "clamp minimum exceeds maximum",
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = work.pop() {
            if !seen.insert(id) {
                continue;
            }
            match b.exprs().get(id) {
                Some(&HirExpr::Literal(Literal::Int(k) | Literal::U64(k))) if large(b, k) => {
                    self.lint(id, PRECISION, LOSS)
                }
                Some(&HirExpr::Ident(k)) => work.extend(b.text(k).and_then(|n| local_value(b, n))),
                Some(&HirExpr::Unary { expr, .. } | &HirExpr::Group(expr)) => work.push(expr),
                Some(&HirExpr::Binary { lhs, rhs, .. }) => work.extend([lhs, rhs]),
                Some(HirExpr::Ternary { .. } | HirExpr::Match { .. } | HirExpr::Block(_)) => {
                    work.extend(branches(b, id))
                }
                _ => {}
            }
        }
    }
}

fn number_type(b: &BodyHir, a: Block) -> bool {
    for s in b.block(a).unwrap_or_default() {
        let HirStmt::Type(h) = *s else { continue };
        let Some(&HirType::Named { path, .. }) = b.types().get(h) else {
            continue;
        };
        if sema::nominal_name(b, path).as_deref() == Some("Number") {
            return true;
        }
    }
    false
}

impl Walk<'_> {
    fn lookup_bounds(
        &mut self,
        typed: &sema::TypedBody,
        locals: &Locals,
        resolver: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        for (id, expr) in b.exprs().iter() {
            let HirExpr::Call { callee, args, .. } = *expr else {
                continue;
            };
            if !matches!(
                sema::body_path_string(b, callee).as_deref(),
                Some("contains" | "find_key")
            ) {
                continue;
            }
            let Some(list) = args
                .get(b.args())
                .and_then(|args| args.first())
                .and_then(arg_value)
            else {
                continue;
            };
            if typed
                .expr_type(list)
                .and_then(|ty| typed.types.list_elem(ty))
                .is_none()
            {
                continue;
            }
            if list_bound(b, typed, locals, list, |e| {
                match resolver.eval_const_expr(self.owner, b, e, &BTreeMap::new(), None) {
                    Some(V::List(ref items)) => Some(items.len()),
                    _ => None,
                }
            }) > 256
            {
                self.lint(id,"unbounded_list_lookup", "List lookup raises LookupLimit above 256 items. Use lookup(table, key) with KeyedTable<K, V> for O(1) access to dynamic collections");
            }
        }
    }
}

use crate::sema::component::structure::node_items;
use fret_loader::schema::BuiltinProp;
use sema::BindingTarget;
use std::collections::BTreeSet;

type Locals = BTreeMap<ExprId, (Declaration, ExprId)>;

// BindingTarget distinguishes locals from parameters and declarations. Resolve
// each local use to its particular initializer in lexical declaration order.
fn local_bindings(b: &BodyHir, typed: &sema::TypedBody) -> Locals {
    let mut uses = Locals::new();
    if !typed
        .binding_targets
        .values()
        .any(|target| matches!(target, BindingTarget::Local(_)))
    {
        return uses;
    }
    let mut work = vec![(b.root().fields, BTreeMap::new())];
    let mut visited = BTreeSet::new();
    while let Some((block, mut scope)) = work.pop() {
        for stmt in b.block(block).unwrap_or_default() {
            let mut declare = None;
            let expr = match *stmt {
                HirStmt::Node(n) => {
                    if let Some(node) = b.nodes().get(n) {
                        work.push((node.children, scope.clone()));
                    }
                    None
                }
                HirStmt::Control(_, child) | HirStmt::ValueArm(child) => {
                    work.push((child, scope.clone()));
                    None
                }
                HirStmt::Declare(kind, decl) => {
                    let init = result(b, decl);
                    declare = block_name(b, decl).zip(init.map(|value| (kind, value)));
                    init
                }
                HirStmt::Expr(e) => Some(e),
                HirStmt::Argument(a) => b.args().get(a.index()).and_then(arg_value),
                HirStmt::Attr(a) => match b.attrs().get(a) {
                    Some(&HirAttr::Property(_, e)) => Some(e),
                    Some(&HirAttr::Binding(_, _, child)) => {
                        work.push((child, scope.clone()));
                        None
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(e) = expr {
                sema::expr::visit_expr(b, e, |id, expr| {
                    if let HirExpr::Block(child) = expr
                        && visited.insert(id)
                    {
                        work.push((child, scope.clone()));
                    }
                    if let Some(BindingTarget::Local(name)) = typed.binding_targets.get(&id.index())
                        && let Some(&init) = scope.get(name.as_str())
                    {
                        uses.insert(id, init);
                    }
                    false
                });
            }
            if let Some((name, value)) = declare {
                scope.insert(name, value);
            }
        }
    }
    uses
}

// Saturate at the first unsafe size. Memoization preserves multiplicity when
// the same shared list occurs in several spreads without expanding its values.
fn list_bound(
    b: &BodyHir,
    typed: &sema::TypedBody,
    locals: &Locals,
    root: ExprId,
    mut constant: impl FnMut(ExprId) -> Option<usize>,
) -> usize {
    const UNKNOWN: usize = 257;
    enum Step {
        Visit(ExprId),
        Finish(ExprId, Option<usize>, Vec<ExprId>),
    }
    let mut work = vec![Step::Visit(root)];
    let mut bounds = BTreeMap::new();
    while let Some(step) = work.pop() {
        match step {
            Step::Visit(e) => {
                if bounds.contains_key(&e) {
                    continue;
                }
                // A back edge observes UNKNOWN until the initializer is proved.
                bounds.insert(e, UNKNOWN);
                let (base, deps) = match b.exprs().get(e) {
                    Some(HirExpr::List(items)) => {
                        let Some(args) = items.get(b.args()) else {
                            continue;
                        };
                        let deps: Vec<_> = args
                            .iter()
                            .filter_map(|arg| {
                                if let HirArg::Spread(e) = *arg {
                                    Some(e)
                                } else {
                                    None
                                }
                            })
                            .collect();
                        (Some(args.len() - deps.len()), deps)
                    }
                    _ => match typed.binding_targets.get(&e.index()) {
                        Some(BindingTarget::Declaration(_, ItemKind::Const)) => {
                            bounds.insert(e, constant(e).unwrap_or(UNKNOWN).min(UNKNOWN));
                            continue;
                        }
                        Some(BindingTarget::Local(_)) => {
                            let Some(&(Declaration::Let | Declaration::Computed, init)) =
                                locals.get(&e)
                            else {
                                continue;
                            };
                            (None, vec![init])
                        }
                        _ => {
                            let deps = branches(b, e);
                            if deps.is_empty() || deps == [e] {
                                continue;
                            }
                            (None, deps)
                        }
                    },
                };
                work.push(Step::Finish(e, base, deps.clone()));
                work.extend(deps.into_iter().map(Step::Visit));
            }
            Step::Finish(e, base, deps) => {
                let bound = deps
                    .into_iter()
                    .map(|d| bounds.get(&d).copied().unwrap_or(UNKNOWN))
                    .fold(base.unwrap_or(0), |acc, n| {
                        if base.is_some() {
                            acc.saturating_add(n)
                        } else {
                            acc.max(n)
                        }
                    });
                bounds.insert(e, bound.min(UNKNOWN));
            }
        }
    }
    bounds.get(&root).copied().unwrap_or(UNKNOWN)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValuePath {
    target: BindingTarget,
    local: Option<ExprId>,
    fields: Vec<String>,
}

struct Argument<'a> {
    key: Option<&'a str>,
    expr: ExprId,
    fields: Vec<String>,
}
fn arguments<'a>(b: &'a BodyHir, node: &HirNode) -> impl Iterator<Item = Argument<'a>> + 'a {
    node_items(b, node).filter_map(move |stmt| {
        let HirStmt::Attr(id) = stmt else { return None };
        let mut fields = Vec::new();
        let (key, expr) = match *b.attrs().get(id)? {
            HirAttr::Property(key, expr) => (key.and_then(|k| b.text(k)), expr),
            HirAttr::Binding(key, _, block) => {
                let expr = b.block(block)?.iter().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    HirStmt::Control(Control::Place, path) => {
                        for stmt in b.block(path)? {
                            if let HirStmt::Control(Control::Field, field) = *stmt {
                                let name = b.block(field)?.iter().find_map(|s| match *s {
                                    HirStmt::Modifier(k)
                                    | HirStmt::Label(k)
                                    | HirStmt::Binder(k) => b.text(k),
                                    _ => None,
                                })?;
                                fields.push(name.to_owned());
                            }
                        }
                        result(b, path)
                    }
                    _ => None,
                })?;
                (b.text(key), expr)
            }
            _ => return None,
        };
        Some(Argument { key, expr, fields })
    })
}

fn value_path(
    b: &BodyHir,
    typed: &sema::TypedBody,
    locals: &Locals,
    mut e: ExprId,
    mut fields: Vec<String>,
) -> Option<ValuePath> {
    let mut seen = BTreeSet::new();
    while seen.insert(e) {
        match *b.exprs().get(e)? {
            HirExpr::Group(inner) => e = inner,
            HirExpr::Field { base, field, .. } => {
                fields.insert(0, b.text(field)?.into());
                e = base;
            }
            _ => {
                let target = typed.binding_targets.get(&e.index())?.clone();
                let local = locals.get(&e).copied();
                if let Some((Declaration::Let | Declaration::Computed, init)) = local {
                    e = init;
                    continue;
                }
                return Some(ValuePath {
                    target,
                    local: local.map(|(_, id)| id),
                    fields,
                });
            }
        }
    }
    None
}

type Port = (OwnerId, String);
type Paths = BTreeMap<Port, BTreeSet<Vec<String>>>;
#[derive(Default)]
pub(super) struct ComponentFlows {
    sensitive: Paths,
    public: Paths,
}

fn secret_editor(
    r: &mut HirResolver<'_>,
    owner: OwnerId,
    b: &BodyHir,
    node: &HirNode,
    tag: &str,
) -> bool {
    Controller::is_text_editor_tag(tag)
        && sema::component::node_prop_expr(b, node, "secret").is_some_and(|e| {
            matches!(
                r.eval_const_expr(owner, b, e, &BTreeMap::new(), None),
                Some(V::Bool(true))
            )
        })
}

// Trace the same field paths in both directions through component calls.
// Keep the two summaries independent: an editor may also display its input.
pub(super) fn component_flows(i: &Inputs, r: &mut HirResolver<'_>) -> ComponentFlows {
    let mut callers = BTreeMap::<Port, Vec<(OwnerId, Argument<'_>)>>::new();
    let mut scopes = BTreeMap::new();
    let mut pending = Vec::new();
    for (&owner, typed) in &i.typed {
        let Some((_, _, b)) = r.universe.body(owner) else {
            continue;
        };
        if b.root().kind != ItemKind::Component {
            continue;
        }
        let locals = local_bindings(b, typed);
        let mut seed = |expr, fields, sensitive| {
            for path in value_sources(b, typed, &locals, expr, fields) {
                if let BindingTarget::Param(param) = path.target {
                    pending.push(((owner, param), path.fields, sensitive));
                }
            }
        };
        for node in b.nodes().values() {
            let Some(tag) = sema::nominal_name(b, node.tag) else {
                continue;
            };
            let editor = secret_editor(r, owner, b, node, &tag);
            let callee = r
                .universe
                .resolve(owner.file, &tag)
                .filter(|s| s.kind == ItemKind::Component);
            for arg in arguments(b, node) {
                if let Some(target) = &callee {
                    if let Some(key) = arg.key {
                        callers
                            .entry((target.owner, key.into()))
                            .or_default()
                            .push((owner, arg));
                    }
                } else if editor && arg.key == Some("value") {
                    seed(arg.expr, arg.fields, true);
                } else if public_sink(&tag, arg.key) {
                    seed(arg.expr, arg.fields, false);
                }
            }
        }
        for e in public_expressions(b) {
            seed(e, Vec::new(), false);
        }
        scopes.insert(owner, (b, typed, locals));
    }
    let mut flows = ComponentFlows::default();
    while let Some((port, fields, sensitive)) = pending.pop() {
        let summary = if sensitive {
            &mut flows.sensitive
        } else {
            &mut flows.public
        };
        let paths = summary.entry(port.clone()).or_default();
        if paths.iter().any(|path| fields.starts_with(path)) {
            continue;
        }
        paths.insert(fields.clone());
        for (caller, arg) in callers.get(&port).into_iter().flatten() {
            let Some((b, typed, locals)) = scopes.get(caller) else {
                continue;
            };
            let mut projected = arg.fields.clone();
            projected.extend_from_slice(&fields);
            for path in value_sources(b, typed, locals, arg.expr, projected) {
                if let BindingTarget::Param(param) = path.target {
                    pending.push(((*caller, param), path.fields, sensitive));
                }
            }
        }
    }
    flows
}

fn public_sink(tag: &str, key: Option<&str>) -> bool {
    use BuiltinProp::*;
    let prop = key
        .and_then(BuiltinProp::from_name)
        .map(|prop| prop.for_host(tag));
    matches!(
        prop,
        Some(
            Placeholder
                | A11yLabel
                | AriaLabel
                | A11yDescription
                | Description
                | AriaValuetext
                | A11yKeyshortcuts
                | AriaKeyshortcuts
        )
    ) || matches!(key, Some("tooltip" | "clipboard" | "a11y_value"))
        || Controller::is_text_editor_tag(tag) && prop == Some(Value)
        || matches!(tag, "text" | "rich_text" | "rich-text")
            && (key.is_none() || matches!(prop, Some(Text | Content | Value | RichText | Rich)))
}

fn value_sources(
    b: &BodyHir,
    typed: &sema::TypedBody,
    locals: &Locals,
    e: ExprId,
    fields: Vec<String>,
) -> Vec<ValuePath> {
    let mut sources = Vec::new();
    let mut work = vec![(e, fields)];
    let mut seen = BTreeSet::new();
    while let Some((e, fields)) = work.pop() {
        if typed.expr_type(e).and_then(|t| typed.types.as_primitive(t))
            == Some(sema::types::PrimitiveType::Bool)
        {
            continue;
        }
        if !seen.insert((e, fields.clone())) {
            continue;
        }
        match b.exprs().get(e) {
            Some(&HirExpr::Field { base, field, .. }) => {
                let mut fields = fields;
                if let Some(key) = b.text(field) {
                    fields.insert(0, key.into());
                }
                work.push((base, fields));
            }
            Some(&HirExpr::Group(inner)) => work.push((inner, fields)),
            Some(HirExpr::Ident(_) | HirExpr::Path(_)) => {
                if let Some(&(Declaration::Let | Declaration::Computed, init)) = locals.get(&e) {
                    work.push((init, fields));
                } else if let Some(path) = value_path(b, typed, locals, e, fields) {
                    sources.push(path);
                }
            }
            Some(HirExpr::Ternary { .. } | HirExpr::Match { .. } | HirExpr::Block(_)) => {
                work.extend(branches(b, e).into_iter().map(|id| (id, fields.clone())))
            }
            Some(&HirExpr::Binary { lhs, rhs, .. }) => {
                work.extend([(lhs, Vec::new()), (rhs, Vec::new())])
            }
            Some(&HirExpr::Record(args)) if !fields.is_empty() => {
                let Some((field, tail)) = fields.split_first() else {
                    continue;
                };
                // Record construction is last-write-wins. A typed spread only
                // shadows earlier writers of the fields it actually contains.
                for arg in args.get(b.args()).unwrap_or_default().iter().rev() {
                    match *arg {
                        HirArg::Named(key, value) if b.text(key) == Some(field.as_str()) => {
                            work.push((value, tail.to_vec()));
                            break;
                        }
                        HirArg::Spread(value) => {
                            if let Some(ty) = typed.expr_type(value) {
                                if typed.types.field(ty, field).is_none() {
                                    continue;
                                }
                                work.push((value, fields));
                                break;
                            }
                            work.push((value, fields.clone()));
                        }
                        _ => {}
                    }
                }
            }
            Some(
                &HirExpr::Call { args, .. }
                | &HirExpr::Record(args)
                | &HirExpr::Tuple(args)
                | &HirExpr::List(args)
                | &HirExpr::FmtString(args),
            ) => {
                for value in args
                    .get(b.args())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(arg_value)
                {
                    work.push((value, Vec::new()));
                }
            }
            _ => {}
        }
    }
    sources
}

fn public_expressions(b: &BodyHir) -> Vec<ExprId> {
    let mut expressions = Vec::new();
    for &stmt in b.stmts() {
        if let HirStmt::Control(Control::Emit, block) = stmt {
            for s in b.block(block).unwrap_or_default() {
                if let HirStmt::Argument(id) = *s
                    && let Some(e) = b.args().get(id.index()).and_then(arg_value)
                {
                    expressions.push(e);
                }
            }
        }
    }
    expressions.extend(
        b.exprs()
            .iter()
            .filter_map(|(id, expr)| matches!(expr, HirExpr::FmtString(_)).then_some(id)),
    );
    expressions
}

impl Walk<'_> {
    fn secret_sinks(&mut self, typed: &sema::TypedBody, locals: &Locals, r: &mut HirResolver<'_>) {
        let b = self.b;
        let mut secrets = Vec::new();
        let mut sinks = BTreeSet::new();
        for node in b.nodes().values() {
            let Some(tag) = sema::nominal_name(b, node.tag) else {
                continue;
            };
            let editor = secret_editor(r, self.owner, b, node, &tag);
            let callee = r
                .universe
                .resolve(self.owner.file, &tag)
                .filter(|s| s.kind == ItemKind::Component);
            for arg in arguments(b, node) {
                if let Some(target) = &callee {
                    let Some(key) = arg.key else { continue };
                    let port = (target.owner, key.into());
                    let project = |path: &[String]| {
                        let mut fields = arg.fields.clone();
                        fields.extend_from_slice(path);
                        fields
                    };
                    for fields in self.flows.sensitive.get(&port).into_iter().flatten() {
                        if let Some(path) = value_path(b, typed, locals, arg.expr, project(fields))
                        {
                            secrets.push(path);
                        }
                    }
                    for fields in self.flows.public.get(&port).into_iter().flatten() {
                        sinks.insert((arg.expr, project(fields)));
                    }
                } else if editor && arg.key == Some("value") {
                    if let Some(path) = value_path(b, typed, locals, arg.expr, arg.fields) {
                        secrets.push(path);
                    }
                } else if public_sink(&tag, arg.key) {
                    sinks.insert((arg.expr, arg.fields));
                }
            }
        }
        if secrets.is_empty() {
            return;
        }
        sinks.extend(public_expressions(b).into_iter().map(|e| (e, Vec::new())));
        let mut reported = BTreeSet::new();
        for (e, fields) in sinks {
            if !reported.contains(&e)
                && value_sources(b, typed, locals, e, fields)
                    .iter()
                    .any(|path| {
                        secrets.iter().any(|secret| {
                            secret.target == path.target
                                && secret.local == path.local
                                && (path.fields.starts_with(&secret.fields)
                                    || secret.fields.starts_with(&path.fields))
                        })
                    })
            {
                reported.insert(e);
                self.lint(e,"secret_value_exposed","Secret editor content reaches a public value. Use a fixed label or mask and submit through a trusted host binding");
            }
        }
    }
}
