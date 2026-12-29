//! Lowering and verification for the ABI v1 flat expression section.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::{BTreeMap, BTreeSet};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use fret_loader::{
    BundleRole, LoadError, SafeBytes, expr_dag::*, type_table::*, verify_static_rgba_slot,
};

use crate::model::types::EncodedTypes;

const INVALID: LoadError = LoadError::InvalidExprDagTopology;
const CAPACITY: LoadError = LoadError::QuotaExceededFailClosed;
const HEADER_LEN: usize = 16;
const DESC_LEN: usize = 16;
const OP_LEN: usize = 8;

pub(crate) use fret_loader::expr_dag::{
    ARITH_ABS, ARITH_ADD, ARITH_ATAN2, ARITH_CEIL, ARITH_COS, ARITH_DIV, ARITH_FLOOR, ARITH_GE,
    ARITH_GT, ARITH_HYPOT, ARITH_INVERSE_LERP, ARITH_LE, ARITH_LENGTH_TO_SIZE,
    ARITH_LENGTH_TO_TRACK, ARITH_LERP, ARITH_LT, ARITH_MAX, ARITH_MIN, ARITH_MUL, ARITH_NEG,
    ARITH_NOT, ARITH_NUMBER, ARITH_PCT, ARITH_RATIO, ARITH_REM, ARITH_REMAP, ARITH_ROUND,
    ARITH_SIN, ARITH_SQRT, ARITH_SUB, COLOR_LINEAR_RGBA, COLOR_MIX, COLOR_OKLCH, COLOR_SRGBA,
    COLOR_WITH_ALPHA, GRADIENT_CONIC, GRADIENT_LINEAR, GRADIENT_RADIAL, SIZE_AUTO_FILL,
    SIZE_AUTO_FIT, SIZE_FIT_CONTENT, SIZE_FLEX_FIT, SIZE_FR, SIZE_MINMAX, SIZE_REPEAT,
    SIZE_TRACK_FR,
};

pub(crate) fn builtin_apply_info(name: &str) -> Option<(usize, u8, u16)> {
    use fret_loader::{
        OP_CONSTRUCT_SIZE, OP_LIST_LEN, OP_PURE_ARITH, OP_PURE_CLAMP, OP_PURE_COLOR_OP,
    };
    if let Some(math) = fret_loader::MathIntrinsic::by_name(name) {
        return Some((math.signature().arity(), OP_PURE_ARITH, math.mode()));
    }
    Some(match name {
        "clamp" => (3, OP_PURE_CLAMP, 0),
        "min" => (2, OP_PURE_ARITH, ARITH_MIN),
        "max" => (2, OP_PURE_ARITH, ARITH_MAX),
        "round" => (1, OP_PURE_ARITH, ARITH_ROUND),
        "floor" => (1, OP_PURE_ARITH, ARITH_FLOOR),
        "ceil" => (1, OP_PURE_ARITH, ARITH_CEIL),
        "abs" => (1, OP_PURE_ARITH, ARITH_ABS),
        "lerp" => (3, OP_PURE_ARITH, ARITH_LERP),
        "inverse_lerp" => (3, OP_PURE_ARITH, ARITH_INVERSE_LERP),
        "remap" => (5, OP_PURE_ARITH, ARITH_REMAP),
        "len" => (1, OP_LIST_LEN, 0),
        "pct" => (1, OP_PURE_ARITH, ARITH_PCT),
        "ratio" => (1, OP_PURE_ARITH, ARITH_RATIO),
        "fr" => (1, OP_CONSTRUCT_SIZE, SIZE_FR),
        "flex_fit" => (1, OP_CONSTRUCT_SIZE, SIZE_FLEX_FIT),
        "fit_content" => (1, OP_CONSTRUCT_SIZE, SIZE_FIT_CONTENT),
        "minmax" => (2, OP_CONSTRUCT_SIZE, SIZE_MINMAX),
        "repeat" => (2, OP_CONSTRUCT_SIZE, SIZE_REPEAT),
        "auto_fill" => (1, OP_CONSTRUCT_SIZE, SIZE_AUTO_FILL),
        "auto_fit" => (1, OP_CONSTRUCT_SIZE, SIZE_AUTO_FIT),
        "srgba" => (4, OP_PURE_COLOR_OP, COLOR_SRGBA),
        "linear_rgba" => (4, OP_PURE_COLOR_OP, COLOR_LINEAR_RGBA),
        "oklch" => (3, OP_PURE_COLOR_OP, COLOR_OKLCH),
        "with_alpha" => (2, OP_PURE_COLOR_OP, COLOR_WITH_ALPHA),
        "mix_color" => (3, OP_PURE_COLOR_OP, COLOR_MIX),
        _ => return None,
    })
}

/// Both the type and operands participate in identity. Retyping an alias
/// therefore gets a fresh identity through copy-on-write.
#[derive(Clone)]
pub(crate) struct Expr(Arc<ExprNode>);

#[derive(Clone, Debug)]
pub(crate) struct ExprNode {
    pub(crate) ty: u16,
    pub(crate) kind: ExprKind,
    // Diagnostic provenance only. Never part of structural identity or the ABI.
    pub(crate) site: Option<(crate::hir::OwnerId, crate::hir::ExprId)>,
}

impl std::ops::Deref for Expr {
    type Target = ExprNode;
    fn deref(&self) -> &ExprNode {
        &self.0
    }
}
impl std::ops::DerefMut for Expr {
    fn deref_mut(&mut self) -> &mut ExprNode {
        Arc::make_mut(&mut self.0)
    }
}

impl ExprNode {
    fn take_kind(&mut self) -> ExprKind {
        std::mem::replace(&mut self.kind, ExprKind::Constant(Constant::Bits(0)))
    }
}

impl Drop for ExprNode {
    fn drop(&mut self) {
        fn drain(value: &mut ExprNode, pending: &mut Vec<Expr>) {
            // Leave only a leaf for the compiler-generated field drop glue.
            use ExprKind::*;
            match value.take_kind() {
                Unary { value, .. }
                | Field {
                    receiver: value, ..
                }
                | VariantPayload { value, .. }
                | Reorder {
                    receiver: value, ..
                }
                | Wrap(value) => pending.push(value),
                Binary { left, right, .. }
                | Coalesce { left, right }
                | Index {
                    receiver: left,
                    index: right,
                    ..
                } => pending.extend([left, right]),
                Branch { condition, yes, no } => pending.extend([condition, yes, no]),
                Composite { slots } => pending.extend(slots.into_iter().map(|(_, e)| e)),
                Enum { payload, .. } => pending.extend(payload),
                Format(parts) => pending.extend(parts.into_iter().map(|(e, _)| e)),
                Apply { args, .. } | Rich(args) => pending.extend(args),
                Constant(_) | Load { .. } | ScopedPseudo { .. } => {}
            }
        }
        let mut pending = Vec::new();
        drain(self, &mut pending);
        while let Some(child) = pending.pop() {
            // Exactly one concurrent owner receives the last node. Its children
            // are detached before Rust runs its (now leaf-only) drop glue.
            if let Some(mut node) = Arc::into_inner(child.0) {
                drain(&mut node, &mut pending);
            }
        }
    }
}
impl Expr {
    pub(crate) fn new(ty: u16, kind: ExprKind) -> Self {
        Self(Arc::new(ExprNode {
            ty,
            kind,
            site: None,
        }))
    }
    pub(crate) fn at(mut self, owner: crate::hir::OwnerId, id: crate::hir::ExprId) -> Self {
        // References retain the definition site of the original expression.
        if let Some(node) = Arc::get_mut(&mut self.0) {
            node.site.get_or_insert((owner, id));
        }
        self
    }
    pub(crate) fn into_kind(self) -> ExprKind {
        Arc::unwrap_or_clone(self.0).take_kind()
    }
    // Pointer keys are valid only while their source DAG remains alive.
    pub(crate) fn id(&self) -> *const ExprNode {
        Arc::as_ptr(&self.0)
    }

    pub(crate) fn size_clamp(&self) -> Option<&[Expr; 3]> {
        if self.ty == TY_SIZE_SPEC_ID
            && let ExprKind::Apply {
                opcode: OP_CONSTRUCT_SIZE | OP_PURE_CLAMP,
                args,
                ..
            } = &self.kind
        {
            return args.as_slice().try_into().ok();
        }
        None
    }

    pub(crate) fn preorder(&self) -> impl Iterator<Item = &Self> {
        self.preorder_with_refs()
            .filter_map(|(expr, backref)| backref.is_none().then_some(expr))
    }

    // Stable first-visit ordinals describe sharing in diagnostic output.
    fn preorder_with_refs(&self) -> impl Iterator<Item = (&Self, Option<usize>)> {
        let mut seen = HashMap::new();
        let mut pending = vec![self];
        std::iter::from_fn(move || {
            let expr = pending.pop()?;
            let next = seen.len();
            if let Some(&index) = seen.get(&expr.id()) {
                return Some((expr, Some(index)));
            }
            seen.insert(expr.id(), next);
            expr.children_rev(|child, _| pending.push(child));
            Some((expr, None))
        })
    }

    /// Charge before descending so both a deep spine and branch fanout stop
    /// at the split threshold. Each arm inherits only its dominating prefix.
    pub(crate) fn needs_split(&self) -> bool {
        use ExprKind::*;
        enum Task<'a> {
            Visit(&'a Expr),
            Arm(&'a Expr),
            Restore(usize, usize),
        }
        use Task::*;
        const LIMIT: usize = MAX_DAG_LEN / 2;
        let mut live = HashSet::new();
        let mut order = Vec::new();
        let mut pending = vec![Visit(self)];
        let mut depth = 0;
        let mut cost = 0usize;
        while let Some(task) = pending.pop() {
            match task {
                Restore(start, before) => {
                    for id in order.drain(start..) {
                        live.remove(&id);
                    }
                    // The encoder pads an otherwise empty arm with OP_SELECT.
                    if cost == before {
                        cost = cost.saturating_add(1);
                    }
                    depth -= 1;
                }
                Arm(node) => {
                    depth += 1;
                    if depth >= MAX_BRANCH_DEPTH {
                        return true;
                    }
                    pending.extend([Restore(order.len(), cost), Visit(node)]);
                }
                Visit(node) => {
                    if !live.insert(node.id()) {
                        continue;
                    }
                    order.push(node.id());
                    let charge = match &node.kind {
                        Branch { .. } => 2,
                        Coalesce { left, .. } if is_nullable(left.ty) => 4,
                        Index { receiver, .. } if is_nullable(receiver.ty) => 6,
                        Field { receiver, .. } if is_nullable(receiver.ty) => 6,
                        Reorder { indices, .. } => indices.len().saturating_mul(2),
                        Composite { slots } => slots.len(),
                        Format(parts) => parts.len(),
                        Rich(parts) => parts.len().div_ceil(2),
                        Apply { args, .. } if args.len() > 4 => return true,
                        _ => 1,
                    };
                    cost = cost.saturating_add(charge.max(1));
                    if cost >= LIMIT {
                        return true;
                    }
                    node.children_rev(|child, nested| {
                        pending.push(if nested { Arm(child) } else { Visit(child) })
                    });
                }
            }
            if cost >= LIMIT {
                return true;
            }
        }
        false
    }

    // Conditions and receivers are evaluated before opening the branch frame.
    pub(crate) fn children_rev<'a>(&'a self, mut visit: impl FnMut(&'a Expr, bool)) {
        use ExprKind::*;
        match &self.kind {
            Unary { value, .. }
            | Field {
                receiver: value, ..
            }
            | VariantPayload { value, .. }
            | Reorder {
                receiver: value, ..
            }
            | Wrap(value) => visit(value, false),
            Binary { left, right, .. } | Coalesce { left, right } => {
                visit(right, matches!(self.kind, Coalesce { .. }));
                visit(left, false);
            }
            Index {
                receiver, index, ..
            } => {
                visit(index, is_nullable(receiver.ty));
                visit(receiver, false);
            }
            Branch { condition, yes, no } => {
                visit(no, true);
                visit(yes, true);
                visit(condition, false);
            }
            Composite { slots } => slots.iter().rev().for_each(|(_, v)| visit(v, false)),
            Enum { payload, .. } => payload.iter().for_each(|v| visit(v, false)),
            Format(parts) => parts.iter().rev().for_each(|(v, _)| visit(v, false)),
            Apply { args, .. } | Rich(args) => args.iter().rev().for_each(|v| visit(v, false)),
            Constant(_) | Load { .. } | ScopedPseudo { .. } => {}
        }
    }

    pub(crate) fn postorder(&self) -> impl Iterator<Item = &Self> {
        let mut pending = vec![(self, false)];
        let mut seen = HashSet::new();
        std::iter::from_fn(move || {
            loop {
                let (expr, ready) = pending.pop()?;
                if ready {
                    return Some(expr);
                }
                if seen.insert(expr.id()) {
                    pending.push((expr, true));
                    expr.children_rev(|child, _| pending.push((child, false)));
                }
            }
        })
    }

    /// Rewrite once per original node in operand order. Keeping the source
    /// alive until the end prevents key recycling and protects other roots.
    pub(crate) fn visit_mut(&mut self, visit: &mut dyn FnMut(&mut Self)) {
        let mut done = HashMap::<_, Expr>::new();
        for expr in self.postorder() {
            let mut result = expr.with_children(&done);
            visit(&mut result);
            done.insert(expr.id(), result);
        }
        if let Some(root) = done.remove(&self.id()) {
            *self = root;
        }
    }

    pub(crate) fn with_children(&self, done: &HashMap<*const ExprNode, Expr>) -> Expr {
        let mut changed = false;
        self.children_rev(|child, _| {
            changed |= done
                .get(&child.id())
                .is_some_and(|v| !Arc::ptr_eq(&v.0, &child.0));
        });
        if !changed {
            return self.clone();
        }
        Self(Arc::new(ExprNode {
            ty: self.ty,
            kind: self
                .kind
                .map(|child| done.get(&child.id()).unwrap_or(child).clone()),
            site: self.site,
        }))
    }

    /// Transform alternatives, leaving conditions and the interiors of leaves intact.
    pub(crate) fn map_branches<E>(
        &self,
        mut leaf: impl FnMut(&Expr) -> Result<Option<Expr>, E>,
        join: impl Fn(Expr, Expr, Expr) -> Result<Expr, E>,
    ) -> Result<Expr, E> {
        let mut pending = vec![(self, false)];
        let mut done = HashMap::<_, Expr>::new();
        while let Some((node, ready)) = pending.pop() {
            if done.contains_key(&node.id()) {
                continue;
            }
            let result = if !ready && let Some(value) = leaf(node)? {
                value
            } else if let ExprKind::Branch { condition, yes, no } = &node.kind {
                if !ready {
                    pending.extend([(node, true), (no, false), (yes, false)]);
                    continue;
                }
                let get = |child: &Expr| done.get(&child.id()).unwrap_or(child).clone();
                join(condition.clone(), get(yes), get(no))?
            } else {
                unreachable!("only branch nodes may defer their result")
            };
            let result = match node.site {
                Some((owner, id)) => result.at(owner, id),
                None => result,
            };
            done.insert(node.id(), result);
        }
        Ok(done.remove(&self.id()).unwrap_or_else(|| self.clone()))
    }
}

impl std::fmt::Debug for Expr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use ExprKind::*;
        let mut next = 0;
        let mut list = f.debug_list();
        for (i, (node, reference)) in self.preorder_with_refs().enumerate() {
            if i == 64 {
                list.entry(&format_args!("..."));
                break;
            }
            if let Some(id) = reference {
                list.entry(&format_args!("#{id}"));
                continue;
            }
            let label = match &node.kind {
                Constant(_) => "Constant",
                ScopedPseudo { .. } => "ScopedPseudo",
                Load { .. } => "Load",
                Unary { .. } => "Unary",
                Binary { .. } => "Binary",
                Apply { .. } => "Apply",
                Reorder { .. } => "Reorder",
                Field { .. } => "Field",
                Index { .. } => "Index",
                Coalesce { .. } => "Coalesce",
                Branch { .. } => "Branch",
                Composite { .. } => "Composite",
                Enum { .. } => "Enum",
                VariantPayload { .. } => "VariantPayload",
                Format(_) => "Format",
                Rich(_) => "Rich",
                Wrap(_) => "Wrap",
            };
            list.entry(&format_args!("#{next}:{} {label}", node.ty));
            next += 1;
        }
        list.finish()
    }
}

impl PartialEq for Expr {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.0, &other.0) {
            return true;
        }
        if self.ty != other.ty {
            return false;
        }
        // Intern exact shapes in one namespace. Each input contributes only
        // its own nodes, even when the two sharing patterns are unrelated.
        let mut shapes = HashMap::new();
        let mut ids = HashMap::new();
        for node in self.postorder().chain(other.postorder()) {
            let kind = node.kind.map(|child| match ids.get(&child.id()) {
                Some(&id) => id,
                None => unreachable!("postorder operand missing"),
            });
            let next = shapes.len();
            let id = *shapes.entry((node.ty, kind)).or_insert(next);
            ids.insert(node.id(), id);
        }
        ids.get(&self.id()) == ids.get(&other.id())
    }
}
impl Eq for Expr {}

impl Hash for Expr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Equal expressions may have different sharing. Hash child content,
        // never arc addresses or the number of distinct allocations.
        let mut hashes = HashMap::new();
        for expr in self.postorder() {
            let mut h = std::hash::DefaultHasher::new();
            expr.ty.hash(&mut h);
            expr.kind
                .map(|child| hashes.get(&child.id()).copied())
                .hash(&mut h);
            hashes.insert(expr.id(), h.finish());
        }
        hashes.get(&self.id()).hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ExprKind<T = Expr> {
    Constant(Constant),
    ScopedPseudo {
        mask: u32,
        watch: u16,
    },
    Load {
        opcode: u8,
        a: u16,
        b: u16,
    },
    Unary {
        opcode: u8,
        mode: u16,
        value: T,
    },
    Binary {
        opcode: u8,
        mode: u16,
        left: T,
        right: T,
    },
    Apply {
        opcode: u8,
        // Scalar modes occupy arg_c unless that operand is a register. I18n
        // uses arg_a for the key, supplied here or as a leading integer literal.
        mode: u16,
        args: Vec<T>,
    },
    /// Project a record in ABI order from one evaluated receiver.
    Reorder {
        receiver: T,
        indices: Vec<u16>,
    },
    Field {
        receiver: T,
        index: u16,
        optional: bool,
    },
    Index {
        receiver: T,
        index: T,
        optional: bool,
    },
    Coalesce {
        left: T,
        right: T,
    },
    Branch {
        condition: T,
        yes: T,
        no: T,
    },
    Composite {
        slots: Vec<(u16, T)>,
    },
    Enum {
        variant: u16,
        payload: Option<T>,
    },
    VariantPayload {
        value: T,
        variant: u16,
        /// Zero reads the whole payload. Positive indices select packed fields, starting at one.
        index: u16,
    },
    Format(Vec<(T, Option<u8>)>),
    Rich(Vec<T>),
    Wrap(T),
}

impl ExprKind {
    fn map<'a, T>(&'a self, mut f: impl FnMut(&'a Expr) -> T) -> ExprKind<T> {
        use ExprKind::*;
        match *self {
            Constant(ref value) => Constant(value.clone()),
            ScopedPseudo { mask, watch } => ScopedPseudo { mask, watch },
            Load { opcode, a, b } => Load { opcode, a, b },
            Unary {
                opcode,
                mode,
                ref value,
            } => Unary {
                opcode,
                mode,
                value: f(value),
            },
            Binary {
                opcode,
                mode,
                ref left,
                ref right,
            } => Binary {
                opcode,
                mode,
                left: f(left),
                right: f(right),
            },
            Apply {
                opcode,
                mode,
                ref args,
            } => Apply {
                opcode,
                mode,
                args: args.iter().map(f).collect(),
            },
            Reorder {
                ref receiver,
                ref indices,
            } => Reorder {
                receiver: f(receiver),
                indices: indices.clone(),
            },
            Field {
                ref receiver,
                index,
                optional,
            } => Field {
                receiver: f(receiver),
                index,
                optional,
            },
            Index {
                ref receiver,
                ref index,
                optional,
            } => Index {
                receiver: f(receiver),
                index: f(index),
                optional,
            },
            Coalesce {
                ref left,
                ref right,
            } => Coalesce {
                left: f(left),
                right: f(right),
            },
            Branch {
                ref condition,
                ref yes,
                ref no,
            } => Branch {
                condition: f(condition),
                yes: f(yes),
                no: f(no),
            },
            Composite { ref slots } => Composite {
                slots: slots.iter().map(|(k, v)| (*k, f(v))).collect(),
            },
            Enum {
                variant,
                ref payload,
            } => Enum {
                variant,
                payload: payload.as_ref().map(f),
            },
            VariantPayload {
                ref value,
                variant,
                index,
            } => VariantPayload {
                value: f(value),
                variant,
                index,
            },
            Format(ref parts) => Format(parts.iter().map(|(v, p)| (f(v), *p)).collect()),
            Rich(ref spans) => Rich(spans.iter().map(f).collect()),
            Wrap(ref v) => Wrap(f(v)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Constant {
    Bits(u64),
    String(String),
    Color([u32; 4]),
    Asset { id: u32, origin: Arc<AssetOrigin> },
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct AssetOrigin {
    pub(crate) package: usize,
    pub(crate) kind: u8,
    /// Normalized package-relative path, including a sprite key for atlas subresources.
    pub(crate) path: String,
}

impl Constant {
    pub(crate) fn runtime_value(&self) -> Self {
        match self {
            Self::Asset { id, .. } => Self::Bits(u64::from(*id)),
            _ => self.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Dag {
    pub(crate) owner: DagOwnerKind,
    pub(crate) owner_id: u16,
    pub(crate) root: Expr,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct EncodedConstant {
    pub(crate) ty: u16,
    pub(crate) value: Constant,
}

/// Exact source type keyed by the opcode and the two source operands in a DAG's scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EncodedSource {
    pub(crate) opcode: u8,
    pub(crate) a: u16,
    pub(crate) b: u16,
    pub(crate) ty: u16,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct EncodedDags {
    pub(crate) bytes: Vec<u8>,
    pub(crate) constants: Vec<EncodedConstant>,
    /// Source records in descriptor order, each sorted by `(opcode, a, b)`.
    pub(crate) sources: Vec<Vec<EncodedSource>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum DagFailure {
    Instructions,
    ExpressionDepth,
    BranchDepth,
    Invalid,
}
impl std::fmt::Display for DagFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Instructions => write!(
                f,
                "expression DAG exceeds the {MAX_DAG_LEN}-operation instruction limit"
            ),
            Self::ExpressionDepth => write!(
                f,
                "expression DAG exceeds the expression depth limit of {MAX_DAG_LEN}"
            ),
            Self::BranchDepth => write!(
                f,
                "expression DAG exceeds the branch depth limit of {MAX_BRANCH_DEPTH}"
            ),
            Self::Invalid => f.write_str("invalid expression DAG topology, typing, or taint flow"),
        }
    }
}

pub(crate) fn encode(
    dags: &[Dag],
    types: &EncodedTypes,
    role: BundleRole,
    allow_mod_hdr_headroom: bool,
    on_failure: &mut dyn FnMut(&Dag, DagFailure),
) -> Result<EncodedDags, LoadError> {
    let mut output = EncodedDags::default();
    if dags.is_empty() {
        return Ok(output);
    }

    let count = u32::try_from(dags.len()).map_err(|_| CAPACITY)?;
    let mut encoded = Vec::new();
    encoded
        .try_reserve_exact(dags.len())
        .map_err(|_| CAPACITY)?;
    let mut total_ops = 0u32;
    for dag in dags {
        let mut builder = Builder::new(types, dag.owner);
        let result = builder.lower(&dag.root, 0).inspect_err(|err| {
            if *err == INVALID {
                on_failure(dag, builder.failure);
            }
        })?;
        let op_len = u16::try_from(builder.ops.len()).map_err(|_| CAPACITY)?;
        let op_offset = total_ops;
        total_ops = total_ops.checked_add(u32::from(op_len)).ok_or(CAPACITY)?;
        let const_base = u32::try_from(output.constants.len()).map_err(|_| CAPACITY)?;
        const_base
            .checked_add(u32::try_from(builder.constants.len()).map_err(|_| CAPACITY)?)
            .ok_or(CAPACITY)?;

        output.constants.extend(builder.constants);
        output.sources.push(
            builder
                .sources
                .into_iter()
                .map(|((opcode, a, b), ty)| EncodedSource { opcode, a, b, ty })
                .collect(),
        );
        encoded.push((dag, result.ty, op_offset, op_len, const_base, builder.ops));
    }

    let byte_len = dags
        .len()
        .checked_mul(DESC_LEN)
        .and_then(|dir| dir.checked_add(HEADER_LEN))
        .and_then(|prefix| prefix.checked_add((total_ops as usize).checked_mul(OP_LEN)?))
        .ok_or(CAPACITY)?;
    u32::try_from(byte_len).map_err(|_| CAPACITY)?;
    let bytes = &mut output.bytes;
    bytes.try_reserve_exact(byte_len).map_err(|_| CAPACITY)?;
    bytes.extend_from_slice(&count.to_le_bytes());
    bytes.extend_from_slice(&total_ops.to_le_bytes());
    bytes.extend_from_slice(&[0; 8]);
    for (dag, ty, op_offset, op_len, const_base, _) in &encoded {
        bytes.extend_from_slice(&op_offset.to_le_bytes());
        bytes.extend_from_slice(&op_len.to_le_bytes());
        bytes.extend_from_slice(&ty.to_le_bytes());
        bytes.push(types.taint(*ty).ok_or(INVALID)?);
        bytes.push(dag.owner as u8);
        bytes.extend_from_slice(&dag.owner_id.to_le_bytes());
        bytes.extend_from_slice(&const_base.to_le_bytes());
    }
    for (_, _, _, _, _, ops) in encoded {
        for op in ops {
            bytes.extend_from_slice(&[op.opcode, op.flags]);
            for arg in op.args {
                bytes.extend_from_slice(&arg.to_le_bytes());
            }
        }
    }
    verify(&output, types, role, allow_mod_hdr_headroom, &mut |index| {
        if let Some(dag) = dags.get(index) {
            on_failure(dag, DagFailure::Invalid);
        }
    })?;
    Ok(output)
}

#[derive(Debug, Clone, Copy)]
struct Op {
    opcode: u8,
    flags: u8,
    args: [u16; 3],
}

#[derive(Debug, Clone, Copy)]
struct Register {
    index: u16,
    ty: u16,
}

#[derive(Debug, Clone, Copy)]
enum Operand {
    Register(Register),
    Immediate(u16),
}

use Operand::{Immediate as Imm, Register as Reg};

impl Operand {
    fn raw(self) -> u16 {
        match self {
            Self::Register(reg) => reg.index,
            Self::Immediate(n) => n,
        }
    }

    fn reg_flag(self) -> u8 {
        u8::from(matches!(self, Self::Register(_)))
    }
}

const ZERO: Operand = Imm(0);

#[derive(Debug)]
struct Builder<'a> {
    types: &'a EncodedTypes,
    owner: DagOwnerKind,
    ops: Vec<Op>,
    failure: DagFailure,
    branch_depth: usize,
    constants: Vec<EncodedConstant>,
    sources: BTreeMap<(u8, u16, u16), u16>,
    const_regs: BTreeMap<EncodedConstant, Register>,
    registers: HashMap<*const ExprNode, Register>,
    registered: Vec<*const ExprNode>,
    list_regs: Vec<(&'a Expr, Register)>,
    composite_regs: BTreeMap<(u16, u8, [u16; 3]), Register>,
}

// The control stack contains only small continuations. Branch-local register
// maps live separately and are restored at the two dominance boundaries.
struct BranchScope {
    condition: Register,
    marker: Register,
    ty: u16,
    arm_ty: u16,
    then_start: usize,
    register_scope: usize,
    list_scope: usize,
    constants: BTreeMap<EncodedConstant, Register>,
    composites: BTreeMap<(u16, u8, [u16; 3]), Register>,
}

enum Lower<'a> {
    Visit(&'a Expr, usize),
    Cache(&'a Expr, bool),
    Apply(u8, u16, usize, u16),
    TestNull(u16),
    Field(u16, bool, u16),
    Index(&'a Expr, bool, u16, usize),
    ReadIndex(Register, u16),
    Convert(u16),
    Coalesce(&'a Expr, u16, usize),
    Branch(&'a Expr, &'a Expr, u16, usize),
    Else,
    Merge(Register, usize),
    Unwrap(Register),
    Reorder(&'a [u16], u16),
    Payload(u16, u16, u16),
    Wrap(u16),
    Slot(u16),
    Composite(u16, u16, bool, bool, bool),
    Variant(u16, u16, u16),
    Format(Option<u8>, bool),
    Rich(bool, bool),
}

impl<'a> Builder<'a> {
    fn new(types: &'a EncodedTypes, owner: DagOwnerKind) -> Self {
        Self {
            types,
            owner,
            ops: Vec::new(),
            failure: DagFailure::Invalid,
            branch_depth: 0,
            constants: Vec::new(),
            sources: BTreeMap::new(),
            const_regs: BTreeMap::new(),
            registers: HashMap::new(),
            registered: Vec::new(),
            list_regs: Vec::new(),
            composite_regs: BTreeMap::new(),
        }
    }

    fn ty(&self, expr: &Expr) -> Result<u16, LoadError> {
        self.types.id(expr.ty).ok_or(INVALID)
    }

    fn emit(
        &mut self,
        opcode: u8,
        ty: u16,
        [a, b, c]: [Operand; 3],
    ) -> Result<Register, LoadError> {
        if self.ops.len() >= MAX_DAG_LEN {
            self.failure = DagFailure::Instructions;
            return Err(INVALID);
        }
        let coarse = self.types.coarse(ty).filter(|&v| v <= 15).ok_or(INVALID)?;
        let flags = a.reg_flag()
            | (b.reg_flag() << 1)
            | (c.reg_flag() << 2)
            | (coarse << 3)
            | (u8::from(is_nullable(ty)) << 7);
        let index = u16::try_from(self.ops.len()).map_err(|_| INVALID)?;
        self.ops.push(Op {
            opcode,
            flags,
            args: [a.raw(), b.raw(), c.raw()],
        });
        Ok(Register { index, ty })
    }

    fn lower(&mut self, root: &'a Expr, depth: usize) -> Result<Register, LoadError> {
        use Lower::*;
        let mut tasks = vec![Visit(root, depth)];
        let mut values = Vec::<Register>::new();
        let mut branches = Vec::<BranchScope>::new();
        while let Some(task) = tasks.pop() {
            let value = match task {
                Visit(expr, depth) => {
                    if let Some(&reg) = self.registers.get(&expr.id()) {
                        values.push(reg);
                        continue;
                    }
                    if depth >= MAX_DAG_LEN {
                        self.failure = DagFailure::ExpressionDepth;
                        return Err(INVALID);
                    }
                    let ty = self.ty(expr)?;
                    let cache = matches!(
                        expr.kind,
                        ExprKind::Index { .. }
                            | ExprKind::Unary {
                                opcode: OP_LIST_LEN,
                                ..
                            }
                    ) || self.types.kind(base(ty)) == Some(NominalTypeKind::List);
                    if cache
                        && let Some((_, reg)) =
                            self.list_regs.iter().rev().find(|(key, _)| *key == expr)
                    {
                        tasks.push(Cache(expr, false));
                        values.push(*reg);
                        continue;
                    }
                    tasks.push(Cache(expr, cache));
                    if let Some(reg) = self.schedule(expr, ty, depth + 1, &mut tasks)? {
                        values.push(reg);
                    }
                    continue;
                }
                Cache(expr, list) => {
                    let reg = *values.last().ok_or(INVALID)?;
                    self.registers.insert(expr.id(), reg);
                    self.registered.push(expr.id());
                    if list {
                        self.list_regs.push((expr, reg));
                    }
                    continue;
                }
                Apply(op, mode, n, ty) => {
                    let start = values.len().checked_sub(n).ok_or(INVALID)?;
                    let result = self.apply(op, mode, values.get(start..).ok_or(INVALID)?, ty)?;
                    values.truncate(start);
                    result
                }
                TestNull(mode) => {
                    let v = values.pop().ok_or(INVALID)?;
                    let test = self.emit(OP_IS_NULL, TY_BOOL_ID, [Reg(v), ZERO, ZERO])?;
                    if mode == 0 {
                        test
                    } else {
                        self.apply(OP_PURE_ARITH, ARITH_NOT, &[test], TY_BOOL_ID)?
                    }
                }
                Field(index, optional, ty) => {
                    self.field(values.pop().ok_or(INVALID)?, index, optional, ty)?
                }
                Index(index, optional, ty, depth) => {
                    let receiver = values.pop().ok_or(INVALID)?;
                    let list = base(receiver.ty);
                    if self.types.kind(list) != Some(NominalTypeKind::List)
                        || (is_nullable(receiver.ty) && !optional)
                    {
                        return Err(INVALID);
                    }
                    let elem = self.types.child(list, 0).ok_or(INVALID)?;
                    let source = if is_nullable(receiver.ty) {
                        let cond =
                            self.emit(OP_IS_NULL, TY_BOOL_ID, [Reg(receiver), ZERO, ZERO])?;
                        let scope = self.open_branch(cond, [TY_NULL_LITERAL, elem], ty)?;
                        let null = self.null()?;
                        let yes = self.finish_then(&scope, null)?;
                        branches.push(scope);
                        tasks.push(Merge(yes, self.ops.len()));
                        self.unwrap_optional(receiver)?
                    } else {
                        tasks.push(Convert(ty));
                        receiver
                    };
                    tasks.extend([ReadIndex(source, elem), Visit(index, depth)]);
                    continue;
                }
                ReadIndex(receiver, elem) => self.emit(
                    OP_INDEX_LIST,
                    elem,
                    [Reg(receiver), Reg(values.pop().ok_or(INVALID)?), ZERO],
                )?,
                Convert(ty) => self.convert(values.pop().ok_or(INVALID)?, ty)?,
                Coalesce(right, ty, depth) => {
                    let left = values.pop().ok_or(INVALID)?;
                    if left.ty == TY_NULL_LITERAL {
                        tasks.extend([Convert(ty), Visit(right, depth)]);
                        continue;
                    }
                    if !is_nullable(left.ty) {
                        if self.types.secret_inner(left.ty).is_some_and(is_nullable) {
                            return Err(INVALID);
                        }
                        self.convert(left, ty)?
                    } else {
                        let cond = self.emit(OP_IS_NULL, TY_BOOL_ID, [Reg(left), ZERO, ZERO])?;
                        branches.push(self.open_branch(
                            cond,
                            [self.ty(right)?, base(left.ty)],
                            ty,
                        )?);
                        tasks.extend([Unwrap(left), Else, Visit(right, depth)]);
                        continue;
                    }
                }
                Branch(yes, no, ty, depth) => {
                    let cond = values.pop().ok_or(INVALID)?;
                    branches.push(self.open_branch(cond, [self.ty(yes)?, self.ty(no)?], ty)?);
                    tasks.extend([Visit(no, depth), Else, Visit(yes, depth)]);
                    continue;
                }
                Else => {
                    let yes = self.finish_then(
                        branches.last().ok_or(INVALID)?,
                        values.pop().ok_or(INVALID)?,
                    )?;
                    let next = tasks.pop().ok_or(INVALID)?;
                    tasks.extend([Merge(yes, self.ops.len()), next]);
                    continue;
                }
                Merge(yes, start) => self.finish_branch(
                    branches.pop().ok_or(INVALID)?,
                    yes,
                    start,
                    values.pop().ok_or(INVALID)?,
                )?,
                Unwrap(left) => self.unwrap_optional(left)?,
                Reorder(indices, ty) => {
                    let source = values.pop().ok_or(INVALID)?;
                    let target = base(ty);
                    let project = |builder: &mut Self, record| {
                        let mut result = Imm(target);
                        for (slot, &index) in indices.iter().enumerate() {
                            let slot = u16::try_from(slot).map_err(|_| INVALID)?;
                            let field_ty = builder.types.child(target, slot).ok_or(INVALID)?;
                            let field = builder.field(record, index, false, field_ty)?;
                            result = Reg(builder.emit_composite(
                                target,
                                [result, Reg(field), Imm(slot)],
                                false,
                            )?);
                        }
                        match result {
                            Reg(record) => Ok(record),
                            _ => Err(INVALID),
                        }
                    };
                    if is_nullable(source.ty) {
                        self.optional_projection(source, target, ty, project)
                    } else {
                        project(self, source)
                    }?
                }
                Payload(variant, index, ty) => {
                    let v = values.pop().ok_or(INVALID)?;
                    if infer_child_type(self.types, OP_VARIANT_PAYLOAD_GET, v.ty, variant, index)
                        != Some(ty)
                    {
                        return Err(INVALID);
                    }
                    self.emit(
                        OP_VARIANT_PAYLOAD_GET,
                        ty,
                        [Reg(v), Imm(variant), Imm(index)],
                    )?
                }
                Wrap(ty) => self.emit(
                    OP_WRAP_SECRET,
                    ty,
                    [Reg(values.pop().ok_or(INVALID)?), Imm(ty), ZERO],
                )?,
                Slot(ty) => self.for_slot(values.pop().ok_or(INVALID)?, ty)?,
                Composite(comp, slot, first, pair, cse) => {
                    let value = Reg(values.pop().ok_or(INVALID)?);
                    let args = if pair {
                        [Imm(comp), Reg(values.pop().ok_or(INVALID)?), value]
                    } else {
                        let src = if first {
                            Imm(comp)
                        } else {
                            Reg(values.pop().ok_or(INVALID)?)
                        };
                        [src, value, Imm(slot)]
                    };
                    self.emit_composite(comp, args, cse)?
                }
                Variant(ty, variant, slot_ty) => {
                    let reg = self.for_slot(values.pop().ok_or(INVALID)?, slot_ty)?;
                    let result = self.emit(
                        OP_MAKE_COMPOSITE,
                        base(ty),
                        [Imm(base(ty)), Reg(reg), Imm(variant)],
                    )?;
                    self.convert(result, ty)?
                }
                Format(precision, has_prefix) => {
                    let v = values.pop().ok_or(INVALID)?;
                    let prefix = if has_prefix {
                        Some(values.pop().ok_or(INVALID)?)
                    } else {
                        None
                    };
                    let spec = precision.map_or(0, |digits| FMT_PRECISION_FLAG | u16::from(digits));
                    let out = lifted_result(
                        self.types,
                        [prefix.map(|r| r.ty), Some(v.ty), None],
                        TY_STRING_ID,
                    )
                    .ok_or(INVALID)?;
                    self.emit(
                        OP_FORMAT,
                        out,
                        [prefix.map_or(ZERO, Reg), Reg(v), Imm(spec)],
                    )?
                }
                Rich(pair, has_prefix) => {
                    let second = if pair {
                        Some(values.pop().ok_or(INVALID)?)
                    } else {
                        None
                    };
                    let first = values.pop().ok_or(INVALID)?;
                    let prefix = if has_prefix {
                        Some(values.pop().ok_or(INVALID)?)
                    } else {
                        None
                    };
                    let out = lifted_result(
                        self.types,
                        [prefix.map(|r| r.ty), Some(first.ty), second.map(|r| r.ty)],
                        TY_RICH_TEXT_ID,
                    )
                    .ok_or(INVALID)?;
                    self.emit(
                        OP_BUILD_RICH_TEXT,
                        out,
                        [
                            prefix.map_or(ZERO, Reg),
                            Reg(first),
                            second.map_or(ZERO, Reg),
                        ],
                    )?
                }
            };
            values.push(value);
        }
        values.pop().ok_or(INVALID)
    }

    fn schedule(
        &mut self,
        expr: &'a Expr,
        ty: u16,
        depth: usize,
        tasks: &mut Vec<Lower<'a>>,
    ) -> Result<Option<Register>, LoadError> {
        use Lower::*;
        match &expr.kind {
            ExprKind::Constant(value) => return self.constant(ty, value).map(Some),
            ExprKind::ScopedPseudo { mask, watch } => {
                return self
                    .emit(
                        OP_LOAD_PSEUDO_STATE,
                        ty,
                        [Imm(*mask as u16), Imm((*mask >> 16) as u16), Imm(*watch)],
                    )
                    .map(Some);
            }
            ExprKind::Load { opcode, a, b } => return self.load(*opcode, *a, *b, ty).map(Some),
            ExprKind::Unary {
                opcode,
                mode,
                value,
            } => tasks.extend([Apply(*opcode, *mode, 1, ty), Visit(value, depth)]),
            ExprKind::Binary {
                opcode,
                mode,
                left,
                right,
            } => {
                if *opcode == OP_EQ_NE_CMP
                    && (left.ty == TY_NULL_LITERAL || right.ty == TY_NULL_LITERAL)
                {
                    if *mode > 1 || ty != TY_BOOL_ID {
                        return Err(INVALID);
                    }
                    let value = if left.ty == TY_NULL_LITERAL {
                        right
                    } else {
                        left
                    };
                    let value_ty = self.ty(value)?;
                    if self.types.taint(value_ty) == Some(TAINT_OUTER_SECRET) {
                        return Err(INVALID);
                    }
                    if value_ty == TY_NULL_LITERAL || !is_nullable(value_ty) {
                        return self
                            .constant(
                                TY_BOOL_ID,
                                &Constant::Bits(u64::from(
                                    (*mode == 0) == (value_ty == TY_NULL_LITERAL),
                                )),
                            )
                            .map(Some);
                    }
                    tasks.extend([TestNull(*mode), Visit(value, depth)]);
                } else {
                    tasks.extend([
                        Apply(*opcode, *mode, 2, ty),
                        Visit(right, depth),
                        Visit(left, depth),
                    ]);
                }
            }
            ExprKind::Apply { opcode, mode, args } => {
                let (mode, args) = if *opcode == OP_LOAD_I18N {
                    match args.as_slice() {
                        [first, tail @ ..]
                            if matches!(first.ty, TY_INT_ID | TY_U64_ID)
                                && let ExprKind::Constant(Constant::Bits(key)) = first.kind =>
                        {
                            (u16::try_from(key).map_err(|_| INVALID)?, tail)
                        }
                        args => (*mode, args),
                    }
                } else {
                    (*mode, args.as_slice())
                };
                if args.len() > 3 {
                    return Err(INVALID);
                }
                tasks.push(Apply(*opcode, mode, args.len(), ty));
                tasks.extend(args.iter().rev().map(|a| Visit(a, depth)));
            }
            ExprKind::Field {
                receiver,
                index,
                optional,
            } => tasks.extend([
                Field(*index, *optional || continues_optional_chain(receiver), ty),
                Visit(receiver, depth),
            ]),
            ExprKind::Index {
                receiver,
                index,
                optional,
            } => tasks.extend([
                Index(
                    index,
                    *optional || continues_optional_chain(receiver),
                    ty,
                    depth,
                ),
                Visit(receiver, depth),
            ]),
            ExprKind::Coalesce { left, right } => {
                tasks.extend([Coalesce(right, ty, depth), Visit(left, depth)])
            }
            ExprKind::Branch { condition, yes, no } => {
                tasks.extend([Branch(yes, no, ty, depth), Visit(condition, depth)])
            }
            ExprKind::Reorder { receiver, indices } => {
                tasks.extend([Reorder(indices, ty), Visit(receiver, depth)])
            }
            ExprKind::VariantPayload {
                value,
                variant,
                index,
            } => tasks.extend([Payload(*variant, *index, ty), Visit(value, depth)]),
            ExprKind::Wrap(value) => tasks.extend([Wrap(ty), Visit(value, depth)]),
            ExprKind::Composite { slots } => {
                let comp = base(ty);
                if !matches!(
                    self.types.kind(comp),
                    Some(NominalTypeKind::Struct | NominalTypeKind::Tuple | NominalTypeKind::List)
                ) {
                    return Err(INVALID);
                }
                tasks.push(Convert(ty));
                if slots.is_empty() {
                    return self
                        .emit_composite(comp, [Imm(comp), ZERO, ZERO], depth > 1)
                        .map(Some);
                }
                let pair = matches!(slots.as_slice(), [(0, _), (1, _), ..]);
                let mut seen = BTreeSet::new();
                for (i, (slot, v)) in slots.iter().enumerate().rev() {
                    if !seen.insert(*slot) {
                        return Err(INVALID);
                    }
                    if i > 0 || !pair {
                        tasks.push(Composite(
                            comp,
                            *slot,
                            i == 0,
                            pair && i == 1,
                            depth > 1 || i + 1 < slots.len(),
                        ));
                    }
                    tasks.extend([
                        Slot(self.types.child(comp, *slot).ok_or(INVALID)?),
                        Visit(v, depth),
                    ]);
                }
            }
            ExprKind::Enum { variant, payload } => {
                let id = base(ty);
                if self.types.kind(id) != Some(NominalTypeKind::Enum)
                    || *variant >= self.types.slot_count(id).ok_or(INVALID)?
                {
                    return Err(INVALID);
                }
                match (payload, self.types.child(id, *variant)) {
                    (None, None) => {
                        tasks.push(Convert(ty));
                        return self
                            .emit(OP_MAKE_COMPOSITE, id, [Imm(id), Imm(*variant), ZERO])
                            .map(Some);
                    }
                    (Some(value), Some(slot)) => {
                        tasks.extend([Variant(ty, *variant, slot), Visit(value, depth)])
                    }
                    _ => return Err(INVALID),
                }
            }
            ExprKind::Format(parts) => {
                tasks.push(Convert(ty));
                if parts.is_empty() {
                    return self
                        .constant(TY_STRING_ID, &Constant::String(String::new()))
                        .map(Some);
                }
                for (i, (v, precision)) in parts.iter().enumerate().rev() {
                    tasks.extend([Format(*precision, i != 0), Visit(v, depth)]);
                }
            }
            ExprKind::Rich(spans) => {
                if spans.is_empty() {
                    return Err(INVALID);
                }
                tasks.push(Convert(ty));
                for (i, chunk) in spans.chunks(2).enumerate().rev() {
                    tasks.push(Rich(chunk.len() == 2, i != 0));
                    tasks.extend(chunk.iter().rev().map(|e| Visit(e, depth)));
                }
            }
        }
        Ok(None)
    }

    fn emit_composite(
        &mut self,
        ty: u16,
        operands: [Operand; 3],
        allow_cse: bool,
    ) -> Result<Register, LoadError> {
        let coarse = self.types.coarse(ty).filter(|&v| v <= 15).ok_or(INVALID)?;
        let flags = operands[0].reg_flag()
            | (operands[1].reg_flag() << 1)
            | (operands[2].reg_flag() << 2)
            | (coarse << 3)
            | (u8::from(is_nullable(ty)) << 7);
        let key = (ty, flags, operands.map(Operand::raw));
        if allow_cse && let Some(&existing) = self.composite_regs.get(&key) {
            return Ok(existing);
        }
        let reg = self.emit(OP_MAKE_COMPOSITE, ty, operands)?;
        self.composite_regs.entry(key).or_insert(reg);
        Ok(reg)
    }

    fn constant(&mut self, ty: u16, value: &Constant) -> Result<Register, LoadError> {
        let encoded = EncodedConstant {
            ty,
            value: value.runtime_value(),
        };
        let opcode = match value {
            Constant::Color(_) => OP_CONST_COLOR,
            _ => OP_CONST_SCALAR,
        };
        constant_ty(&encoded, opcode).ok_or(INVALID)?;
        if let Some(&existing) = self.const_regs.get(&encoded) {
            return Ok(existing);
        }
        let index = u16::try_from(self.constants.len()).map_err(|_| CAPACITY)?;
        self.constants.push(encoded.clone());
        let reg = self.emit(opcode, ty, [Imm(index), ZERO, ZERO])?;
        self.const_regs.insert(encoded, reg);
        Ok(reg)
    }

    fn record_source(&mut self, opcode: u8, a: u16, b: u16, ty: u16) -> Result<(), LoadError> {
        if self
            .sources
            .insert((opcode, a, b), ty)
            .is_some_and(|previous| previous != ty)
        {
            return Err(INVALID);
        }
        Ok(())
    }

    fn load(&mut self, opcode: u8, a: u16, b: u16, ty: u16) -> Result<Register, LoadError> {
        match opcode {
            OP_LOAD_PSEUDO_STATE if ty == TY_BOOL_ID => {
                fret_loader::PseudoStateMask::from_split_u16(a, b)?;
            }
            OP_LOAD_TOKEN | OP_IS_PROVIDED => self.record_source(opcode, a, b, ty)?,
            OP_LOAD_PARAM
            | OP_LOAD_EXTERN
            | OP_LOAD_STATE
            | OP_LOAD_CONTEXT
            | OP_LOAD_CONTAINER
            | OP_LOAD_SCROLL_PROGRESS
            | OP_LOAD_SCROLL_CAN_SCROLL
            | OP_LOAD_I18N
                if b == 0 =>
            {
                self.record_source(opcode, a, b, ty)?
            }
            _ => return Err(INVALID),
        }
        self.emit(opcode, ty, [Imm(a), Imm(b), ZERO])
    }

    fn apply(
        &mut self,
        opcode: u8,
        mode: u16,
        args: &[Register],
        ty: u16,
    ) -> Result<Register, LoadError> {
        let (opcode, mode) =
            if opcode == OP_CONSTRUCT_SIZE && self.owner != DagOwnerKind::AppComponent {
                match args {
                    [_, _, _] if mode == 0 && ty == TY_SIZE_SPEC_ID => (OP_PURE_CLAMP, 0),
                    [_] | [_, _] if mode <= SIZE_AUTO_FIT => {
                        (OP_PURE_ARITH, ARITH_SIZE_MODE_BASE + mode)
                    }
                    _ => return Err(INVALID),
                }
            } else {
                (opcode, mode)
            };
        let operands = match (opcode, args) {
            (OP_IS_NULL | OP_UNWRAP_OPT | OP_LIST_LEN, [a]) if mode == 0 => [Reg(*a), ZERO, ZERO],
            (OP_FIELD_OR_TUPLE_GET, [a]) => return self.field(*a, mode, false, ty),
            (OP_IS_VARIANT | OP_VARIANT_PAYLOAD_GET, [a]) => [Reg(*a), Imm(mode), ZERO],
            (OP_WRAP_SECRET, [a]) if mode == 0 => [Reg(*a), Imm(ty), ZERO],
            (OP_EQ_NE_CMP, [a, b]) => [Reg(*a), Reg(*b), Imm(mode)],
            (OP_KEYED_LOOKUP, [table, key]) if mode == 0 => [Reg(*table), ZERO, Reg(*key)],
            (OP_BOUNDED_LOOKUP, [list, key])
                if self.types.kind(list.ty) == Some(NominalTypeKind::List) =>
            {
                [Reg(*list), Imm(mode), Reg(*key)]
            }
            (OP_KEY_CHORD, [hint, mac]) => [Reg(*hint), Reg(*mac), Imm(mode)],
            (OP_KEY_CHORD, [hint, mac, locale]) if mode == 0 => {
                [Reg(*hint), Reg(*mac), Reg(*locale)]
            }
            (OP_INDEX_LIST, [a, b]) if mode == 0 => {
                let elem = infer_child_type(self.types, opcode, a.ty, 0, 0).ok_or(INVALID)?;
                let value = self.emit(opcode, elem, [Reg(*a), Reg(*b), ZERO])?;
                return self.convert(value, ty);
            }
            (OP_SELECT, [yes, no, condition]) if mode == 0 => {
                [Reg(*yes), Reg(*no), Reg(*condition)]
            }
            (OP_BUILD_RICH_TEXT, [a]) if mode == 0 => [Reg(*a), ZERO, ZERO],
            (OP_RICH_SPAN, [a]) if mode == 0 => [Reg(*a), ZERO, ZERO],
            (OP_RICH_SPAN, [a, b]) if mode == 0 => [Reg(*a), Reg(*b), ZERO],
            (OP_RICH_SPAN, [a, b, c]) if mode == 0 => [Reg(*a), Reg(*b), Reg(*c)],
            (OP_LOAD_I18N, args @ ([] | [_] | [_, _])) => {
                self.record_source(opcode, mode, 0, ty)?;
                let arg = |index| args.get(index).copied().map_or(ZERO, Reg);
                [Imm(mode), arg(0), arg(1)]
            }
            (
                OP_PURE_ARITH | OP_PURE_CLAMP | OP_PURE_COLOR_OP | OP_BUILD_GRADIENT
                | OP_CONSTRUCT_SIZE,
                [a],
            ) => [Reg(*a), ZERO, Imm(mode)],
            (
                OP_PURE_ARITH | OP_PURE_CLAMP | OP_PURE_COLOR_OP | OP_BUILD_GRADIENT
                | OP_CONSTRUCT_SIZE,
                [a, b],
            ) => [Reg(*a), Reg(*b), Imm(mode)],
            (OP_PURE_CLAMP | OP_CONSTRUCT_SIZE, [a, b, c]) if mode == 0 => {
                [Reg(*a), Reg(*b), Reg(*c)]
            }
            (OP_PURE_COLOR_OP, [a, b, c]) if matches!(mode, COLOR_MIX | COLOR_OKLCH | 0) => {
                let first = self.types.secret_inner(a.ty).unwrap_or(a.ty);
                if (mode == COLOR_MIX && first != TY_COLOR_ID)
                    || (mode == COLOR_OKLCH && first == TY_COLOR_ID)
                {
                    return Err(INVALID);
                }
                [Reg(*a), Reg(*b), Reg(*c)]
            }
            (OP_BUILD_GRADIENT, [a, b, c]) if matches!(mode, GRADIENT_CONIC | 0) => {
                [Reg(*a), Reg(*b), Reg(*c)]
            }
            _ => return Err(INVALID),
        };
        let operand_types = operands.map(|operand| match operand {
            Reg(register) => Some(register.ty),
            Imm(_) => None,
        });
        let [a, b, c] = operands.map(Operand::raw);
        let inferred = match opcode {
            OP_IS_NULL | OP_IS_VARIANT => Some(TY_BOOL_ID),
            OP_UNWRAP_OPT => operand_types.first().copied().flatten().map(base),
            OP_LIST_LEN | OP_VARIANT_PAYLOAD_GET => operand_types
                .first()
                .copied()
                .flatten()
                .and_then(|id| infer_child_type(self.types, opcode, id, b, c)),
            OP_SELECT => match operand_types {
                [Some(yes), Some(no), Some(TY_BOOL_ID)] => merge_branch_types(yes, no),
                _ => None,
            },
            OP_WRAP_SECRET | OP_LOAD_I18N => Some(ty),
            _ => infer_operator_type(self.types, opcode, operand_types, [a, b, c]),
        };
        if inferred != Some(ty) {
            return Err(INVALID);
        }
        self.emit(opcode, ty, operands)
    }

    fn open_branch(
        &mut self,
        condition: Register,
        [yes, no]: [u16; 2],
        ty: u16,
    ) -> Result<BranchScope, LoadError> {
        if condition.ty != TY_BOOL_ID {
            return Err(INVALID);
        }
        if self.branch_depth >= MAX_BRANCH_DEPTH {
            self.failure = DagFailure::BranchDepth;
            return Err(INVALID);
        }
        self.branch_depth += 1;
        let marker = self.emit(OP_BRANCH_FALSE, TY_BOOL_ID, [Reg(condition), ZERO, ZERO])?;
        Ok(BranchScope {
            condition,
            marker,
            ty,
            arm_ty: merge_branch_types(yes, no).unwrap_or(ty),
            then_start: self.ops.len(),
            register_scope: self.registered.len(),
            list_scope: self.list_regs.len(),
            constants: self.const_regs.clone(),
            composites: self.composite_regs.clone(),
        })
    }
    fn finish_arm(
        &mut self,
        scope: &BranchScope,
        value: Register,
        start: usize,
    ) -> Result<Register, LoadError> {
        let value = self.for_slot(value, scope.arm_ty)?;
        // Only entries present before the branch dominate both arms and the
        // merge. Roll back the arm-local suffix, including fallback/index work.
        for key in self.registered.drain(scope.register_scope..) {
            self.registers.remove(&key);
        }
        self.list_regs.truncate(scope.list_scope);
        if self.ops.len() == start {
            self.emit(
                OP_SELECT,
                value.ty,
                [Reg(value), Reg(value), Reg(scope.condition)],
            )
        } else {
            Ok(value)
        }
    }
    fn finish_then(&mut self, scope: &BranchScope, value: Register) -> Result<Register, LoadError> {
        let yes = self.finish_arm(scope, value, scope.then_start)?;
        self.const_regs.clone_from(&scope.constants);
        self.composite_regs.clone_from(&scope.composites);
        Ok(yes)
    }
    fn finish_branch(
        &mut self,
        scope: BranchScope,
        yes: Register,
        else_start: usize,
        no: Register,
    ) -> Result<Register, LoadError> {
        let no = self.finish_arm(&scope, no, else_start)?;
        self.branch_depth -= 1;
        self.const_regs = scope.constants;
        self.composite_regs = scope.composites;
        let merged = merge_branch_types(yes.ty, no.ty).ok_or(INVALID)?;
        let then_len = u16::try_from(else_start - scope.then_start).map_err(|_| INVALID)?;
        let else_len = u16::try_from(self.ops.len() - else_start).map_err(|_| INVALID)?;
        self.ops
            .get_mut(usize::from(scope.marker.index))
            .ok_or(INVALID)?
            .args = [scope.condition.index, then_len, else_len];
        let result = self.emit(
            OP_PHI_MERGE,
            merged,
            [Reg(yes), Reg(no), Imm(scope.marker.index)],
        )?;
        self.convert(result, scope.ty)
    }

    fn for_slot(&mut self, value: Register, ty: u16) -> Result<Register, LoadError> {
        if type_assignable_to_slot(value.ty, ty) {
            Ok(value)
        } else {
            self.convert(value, ty)
        }
    }

    fn convert(&mut self, mut value: Register, ty: u16) -> Result<Register, LoadError> {
        if value.ty == ty {
            return Ok(value);
        }
        if let Some(inner) = self.types.secret_inner(ty) {
            // The target of OP_WRAP_SECRET is always non-nullable. Its inner
            // type may itself be nullable, including a lifted outer optional.
            if value.ty != base(ty) {
                let value_inner = flattened_inner(self.types, value.ty);
                if value_inner != inner || self.types.taint(value.ty) == Some(TAINT_OUTER_SECRET) {
                    if nullable(value_inner) != inner || is_nullable(value.ty) {
                        return Err(INVALID);
                    }
                    value = self.widen(value, nullable(value.ty))?;
                }
                value = self.emit(OP_WRAP_SECRET, base(ty), [Reg(value), Imm(base(ty)), ZERO])?;
            }
        }
        self.widen(value, ty)
    }

    fn widen(&mut self, value: Register, ty: u16) -> Result<Register, LoadError> {
        if value.ty == ty {
            return Ok(value);
        }
        if is_nullable(value.ty) || nullable(value.ty) != ty {
            return Err(INVALID);
        }
        // SELECT computes the exact nullable join while preserving the value.
        let condition = self.constant(TY_BOOL_ID, &Constant::Bits(1))?;
        let null = self.null()?;
        self.emit(OP_SELECT, ty, [Reg(value), Reg(null), Reg(condition)])
    }

    fn null(&mut self) -> Result<Register, LoadError> {
        self.constant(TY_NULL_LITERAL, &Constant::Bits(0))
    }

    fn unwrap_optional(&mut self, value: Register) -> Result<Register, LoadError> {
        self.emit(OP_UNWRAP_OPT, base(value.ty), [Reg(value), ZERO, ZERO])
    }

    fn field(
        &mut self,
        receiver: Register,
        index: u16,
        optional: bool,
        ty: u16,
    ) -> Result<Register, LoadError> {
        let raw_receiver = base(receiver.ty);
        let wrapped = self.types.secret_inner(raw_receiver);
        let container = wrapped.unwrap_or(raw_receiver);
        if !matches!(
            self.types.kind(base(container)),
            Some(NominalTypeKind::Struct | NominalTypeKind::Tuple)
        ) || ((is_nullable(receiver.ty) || is_nullable(container)) && !optional)
        {
            return Err(INVALID);
        }
        let child = self.types.child(base(container), index).ok_or(INVALID)?;
        let projected = if wrapped.is_some() {
            let inner = flattened_inner(self.types, child) | (container & NULLABLE_TYPE_BIT);
            self.types.secret_of(inner).ok_or(INVALID)?
        } else {
            child
        };
        let secret_arg = if wrapped.is_some() {
            Imm(projected)
        } else {
            ZERO
        };
        let project = |builder: &mut Self, value| {
            builder.emit(
                OP_FIELD_OR_TUPLE_GET,
                projected,
                [Reg(value), Imm(index), secret_arg],
            )
        };
        if is_nullable(receiver.ty) {
            self.optional_projection(receiver, projected, ty, project)
        } else {
            let value = project(self, receiver)?;
            self.convert(value, ty)
        }
    }

    fn optional_projection(
        &mut self,
        receiver: Register,
        projected: u16,
        ty: u16,
        project: impl FnOnce(&mut Self, Register) -> Result<Register, LoadError>,
    ) -> Result<Register, LoadError> {
        let is_null = self.emit(OP_IS_NULL, TY_BOOL_ID, [Reg(receiver), ZERO, ZERO])?;
        let scope = self.open_branch(is_null, [TY_NULL_LITERAL, projected], ty)?;
        let null = self.null()?;
        let yes = self.finish_then(&scope, null)?;
        let start = self.ops.len();
        let value = self.unwrap_optional(receiver)?;
        let no = project(self, value)?;
        self.finish_branch(scope, yes, start, no)
    }
}

fn base(ty: u16) -> u16 {
    ty & !NULLABLE_TYPE_BIT
}

fn is_nullable(ty: u16) -> bool {
    ty & NULLABLE_TYPE_BIT != 0
}

fn nullable(ty: u16) -> u16 {
    ty | NULLABLE_TYPE_BIT
}

fn flattened_inner(types: &EncodedTypes, ty: u16) -> u16 {
    types.secret_inner(base(ty)).unwrap_or(ty) | (ty & NULLABLE_TYPE_BIT)
}

fn continues_optional_chain(mut expr: &Expr) -> bool {
    while let ExprKind::Field {
        receiver, optional, ..
    }
    | ExprKind::Index {
        receiver, optional, ..
    } = &expr.kind
    {
        if *optional {
            return true;
        }
        expr = receiver;
    }
    false
}

fn lifted_result(types: &EncodedTypes, operands: [Option<u16>; 3], result: u16) -> Option<u16> {
    let joined = operands
        .into_iter()
        .flatten()
        .try_fold(TAINT_PUBLIC, |joined, ty| {
            Some(join_taint(joined, types.taint(ty)?))
        })?;
    if joined == TAINT_PUBLIC {
        Some(result)
    } else {
        types.secret_of(result)
    }
}

/// Verifies the serialized section using the exact type graph and resolved
/// constant/source tables. The loader owns register liveness, opcode admission,
/// and taint enforcement. The callbacks resolve operands in the bundle's scope.
fn verify(
    encoded: &EncodedDags,
    types: &EncodedTypes,
    role: BundleRole,
    allow_mod_hdr_headroom: bool,
    on_invalid: &mut dyn FnMut(usize),
) -> Result<(), LoadError> {
    if encoded.bytes.is_empty() && encoded.constants.is_empty() && encoded.sources.is_empty() {
        return Ok(());
    }
    let (count, op_base) = verify_flat_expr_dag_directory(&encoded.bytes, role)?;
    if encoded.sources.len() != count {
        return Err(INVALID);
    }
    let bytes = SafeBytes(&encoded.bytes);
    let mut const_base = 0;
    for (index, sources) in encoded.sources.iter().enumerate() {
        let desc = HEADER_LEN + index * DESC_LEN;
        let start = bytes.u32_le(desc).ok_or(INVALID)? as usize;
        let len = usize::from(bytes.u16_le(desc + 4).ok_or(INVALID)?);
        let ty = bytes.u16_le(desc + 6).ok_or(INVALID)?;
        let taint = bytes.u8_at(desc + 8).ok_or(INVALID)?;
        let owner = bytes
            .u8_at(desc + 9)
            .and_then(DagOwnerKind::from_u8)
            .ok_or(INVALID)?;
        if bytes.u32_le(desc + 12).ok_or(INVALID)? as usize != const_base {
            return Err(INVALID);
        }
        let const_end = if index + 1 == count {
            encoded.constants.len()
        } else {
            bytes.u32_le(desc + DESC_LEN + 12).ok_or(INVALID)? as usize
        };
        let constants = encoded
            .constants
            .get(const_base..const_end)
            .ok_or(INVALID)?;
        for constant in constants {
            if let Constant::Color(rgba) = constant.value {
                verify_static_rgba_slot(rgba.map(f32::from_bits), role, allow_mod_hdr_headroom)?;
            }
        }
        const_base = const_end;
        let ops = bytes
            .slice(op_base + start * OP_LEN, len * OP_LEN)
            .ok_or(INVALID)?;
        let context = Verification {
            types,
            constants,
            sources,
        };
        verify_single_flat_expr_dag(
            ops,
            DagVerification {
                role,
                owner_kind: owner,
                allow_mod_hdr_headroom,
                expected_result_ty_id: ty,
                expected_result_taint: taint,
            },
            types,
            |opcode, a, b| context.source(opcode, a, b),
            |id, operands, b, c| context.i18n_type(id, operands, b, c),
        )
        .inspect_err(|err| {
            if *err == INVALID {
                on_invalid(index);
            }
        })?;
    }
    Ok(())
}

#[derive(Debug)]
struct Verification<'a> {
    types: &'a EncodedTypes,
    constants: &'a [EncodedConstant],
    sources: &'a [EncodedSource],
}

impl Verification<'_> {
    fn source(&self, opcode: u8, a: u16, b: u16) -> Option<u16> {
        match opcode {
            OP_CONST_SCALAR | OP_CONST_COLOR => {
                constant_ty(self.constants.get(usize::from(a))?, opcode)
            }
            OP_LOAD_PARAM
            | OP_LOAD_EXTERN
            | OP_LOAD_STATE
            | OP_LOAD_CONTEXT
            | OP_LOAD_CONTAINER
            | OP_LOAD_SCROLL_PROGRESS
            | OP_LOAD_SCROLL_CAN_SCROLL
            | OP_LOAD_TOKEN
            | OP_LOAD_I18N
            | OP_IS_PROVIDED => {
                let index = self
                    .sources
                    .binary_search_by_key(&(opcode, a, b), |source| {
                        (source.opcode, source.a, source.b)
                    })
                    .ok()?;
                let ty = self.sources.get(index)?.ty;
                self.types.taint(ty)?;
                Some(ty)
            }
            _ => None,
        }
    }

    fn i18n_type(&self, id: u16, types: [Option<u16>; 3], b: u16, c: u16) -> Option<u16> {
        let [None, args, inline] = types else {
            return None;
        };
        if !i18n_record(self.types, args, b) || !i18n_record(self.types, inline, c) {
            return None;
        }
        self.source(OP_LOAD_I18N, id, 0)
    }
}

impl DagTypeTable for EncodedTypes {
    fn kind(&self, ty: u16) -> Option<NominalTypeKind> {
        Self::kind(self, ty)
    }

    fn inherent(&self, ty: u16) -> Option<u8> {
        Self::inherent(self, ty)
    }

    fn coarse(&self, ty: u16) -> Option<u8> {
        Self::coarse(self, ty)
    }

    fn slot_count(&self, ty: u16) -> Option<u16> {
        Self::slot_count(self, ty)
    }

    fn child(&self, ty: u16, slot: u16) -> Option<u16> {
        Self::child(self, ty, slot)
    }

    fn secret_of(&self, ty: u16) -> Option<u16> {
        Self::secret_of(self, ty)
    }
}

fn constant_ty(constant: &EncodedConstant, opcode: u8) -> Option<u16> {
    let ty = constant.ty;
    match (&constant.value, opcode) {
        (Constant::Color(_), OP_CONST_COLOR) if ty == TY_COLOR_ID => Some(ty),
        (Constant::String(_), OP_CONST_SCALAR) if base(ty) == TY_STRING_ID => Some(ty),
        (Constant::Bits(bits), OP_CONST_SCALAR) => match base(ty) {
            TY_BOOL_ID if *bits <= 1 => Some(ty),
            TY_NULL_BASE_ID if ty == TY_NULL_LITERAL && *bits == 0 => Some(ty),
            TY_RATIO_ID if (0.0..=1.0).contains(&f64::from_bits(*bits)) => Some(ty),
            TY_NUMBER_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID | TY_DURATION_ID
                if f64::from_bits(*bits).is_finite() =>
            {
                Some(ty)
            }
            TY_LENGTH_ID | TY_SIZE_SPEC_ID | TY_TRACK_SIZE_ID
                if f32::from_bits(*bits as u32).is_finite() =>
            {
                Some(ty)
            }
            TY_INT_ID | TY_U64_ID | TY_ASSET_ICON_ID | TY_ASSET_IMAGE_ID | TY_ASSET_CUE_ID
            | TY_ASSET_FONT_ID | TY_ASSET_CURSOR_ID => Some(ty),
            _ => None,
        },
        _ => None,
    }
}

fn i18n_record(types: &EncodedTypes, ty: Option<u16>, arg: u16) -> bool {
    match ty {
        None => arg == 0,
        Some(ty) => {
            !is_nullable(ty)
                && matches!(
                    types.kind(ty),
                    Some(NominalTypeKind::Struct | NominalTypeKind::Tuple)
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::{TypeError, Types};

    fn encode(
        dags: &[Dag],
        types: &EncodedTypes,
        role: BundleRole,
        allow_hdr: bool,
    ) -> Result<EncodedDags, LoadError> {
        super::encode(dags, types, role, allow_hdr, &mut |_, _| {})
    }

    fn register(result: Result<u16, TypeError>) -> Result<u16, LoadError> {
        result.map_err(|_| INVALID)
    }

    fn bits(ty: u16, value: u64) -> Expr {
        Expr::new(ty, ExprKind::Constant(Constant::Bits(value)))
    }

    fn string(text: &str) -> Expr {
        Expr::new(
            TY_STRING_ID,
            ExprKind::Constant(Constant::String(text.to_owned())),
        )
    }

    fn load(ty: u16, opcode: u8, a: u16, b: u16) -> Expr {
        Expr::new(ty, ExprKind::Load { opcode, a, b })
    }

    fn project(ty: u16, receiver: Expr, index: u16, optional: bool) -> Expr {
        Expr::new(
            ty,
            ExprKind::Field {
                receiver,
                index,
                optional,
            },
        )
    }

    fn apply(ty: u16, opcode: u8, mode: u16, args: Vec<Expr>) -> Expr {
        Expr::new(ty, ExprKind::Apply { opcode, mode, args })
    }

    fn tuple(ty: u16, items: Vec<Expr>) -> Expr {
        let slots = (0u16..).zip(items).collect();
        Expr::new(ty, ExprKind::Composite { slots })
    }

    fn dag(root: Expr) -> Dag {
        Dag {
            owner: DagOwnerKind::AppComponent,
            owner_id: 23,
            root,
        }
    }

    fn app(types: &EncodedTypes, root: Expr) -> Result<EncodedDags, LoadError> {
        encode(&[dag(root)], types, BundleRole::App, false)
    }

    fn ops(encoded: &EncodedDags, index: usize, role: BundleRole) -> Result<&[u8], LoadError> {
        let (count, start) = verify_flat_expr_dag_directory(&encoded.bytes, role)?;
        if index >= count {
            return Err(INVALID);
        }
        let reader = SafeBytes(&encoded.bytes);
        let desc = HEADER_LEN + index * DESC_LEN;
        let offset = reader.u32_le(desc).ok_or(INVALID)? as usize;
        let len = usize::from(reader.u16_le(desc + 4).ok_or(INVALID)?);
        reader
            .slice(start + offset * OP_LEN, len * OP_LEN)
            .ok_or(INVALID)
    }

    fn opcodes(raw: &[u8]) -> Vec<u8> {
        let (ops, rest) = raw.as_chunks::<OP_LEN>();
        assert!(rest.is_empty());
        ops.iter().map(|&[opcode, ..]| opcode).collect()
    }

    #[test]
    fn deep_expression_lifecycle_on_one_mib() -> Result<(), LoadError> {
        let thread = std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                fn assert_send_sync<T: Send + Sync>() {}
                assert_send_sync::<Expr>();
                let hash = |v: &Expr| {
                    let mut h = std::hash::DefaultHasher::new();
                    v.hash(&mut h);
                    h.finish()
                };
                let mut value = bits(TY_INT_ID, 1);
                for _ in 0..8192 {
                    value = Expr::new(
                        TY_INT_ID,
                        ExprKind::Unary {
                            opcode: OP_PURE_ARITH,
                            mode: ARITH_NEG,
                            value,
                        },
                    );
                }
                let debug = format!("{value:?}");
                assert!(debug.contains("...") && debug.len() < 2048);
                let mut copy = value.clone();
                assert!(Arc::ptr_eq(&copy.0, &value.0));
                let mut count = 0;
                copy.visit_mut(&mut |_| count += 1);
                assert_eq!(count, 8193);
                assert!(Arc::ptr_eq(&copy.0, &value.0));
                assert!(value == copy);
                assert_eq!(hash(&value), hash(&copy));
                drop((value, copy));

                let mut shared = load(TY_INT_ID, OP_LOAD_PARAM, 0, 0);
                for depth in 0..8192 {
                    if depth == 30 {
                        let debug = format!("{shared:?}");
                        assert!(debug.contains("#30:"));
                        assert!(debug.ends_with("#1]") && debug.len() < 2048);
                    }
                    shared = add(shared.clone(), shared);
                }
                let mut copy = shared.clone();
                let mut count = 0;
                copy.visit_mut(&mut |_| count += 1);
                assert_eq!(count, 8193);
                assert!(shared == copy);
                assert_eq!(hash(&shared), hash(&copy));
                let folded = crate::model::tokens::fold(copy);
                assert!(Arc::ptr_eq(&shared.0, &folded.0));
                assert_eq!(folded.preorder().count(), 8193);
                drop((shared, folded));
            })
            .map_err(|_| INVALID)?;
        thread.join().map_err(|_| INVALID)
    }

    fn add(left: Expr, right: Expr) -> Expr {
        Expr::new(
            TY_INT_ID,
            ExprKind::Binary {
                opcode: OP_PURE_ARITH,
                mode: ARITH_ADD,
                left,
                right,
            },
        )
    }

    #[test]
    fn alternating_sharing_equality_uses_structural_classes() {
        let build = |parity, leaf| {
            let mut x = bits(TY_INT_ID, leaf);
            for i in 0..8192 {
                let y = if i % 2 == parity {
                    x.clone()
                } else {
                    Expr::new(x.ty, x.kind.clone())
                };
                x = add(x, y);
            }
            x
        };
        let a = build(0, 1);
        let b = build(1, 1);
        assert_eq!(a, b);
        assert_ne!(a, build(1, 2));
    }

    #[test]
    fn repeated_folds_preserve_unmodified_nodes() {
        let mut v = load(TY_INT_ID, OP_LOAD_PARAM, 0, 0);
        for _ in 0..30 {
            let abs = apply(TY_INT_ID, OP_PURE_ARITH, ARITH_ABS, vec![v.clone()]);
            let folded = crate::model::tokens::fold(abs.clone());
            assert!(Arc::ptr_eq(&abs.0, &folded.0));
            v = add(v, folded);
        }
        assert_eq!(v.preorder().count(), 61);
        assert!(!v.needs_split());
    }

    #[test]
    fn split_estimate_respects_arm_and_fallback_dominance() {
        let flag = load(TY_BOOL_ID, OP_LOAD_PARAM, 0, 0);
        let seed = load(TY_INT_ID, OP_LOAD_PARAM, 1, 0);
        let mut term = seed.clone();
        for _ in 0..70 {
            term = add(term, seed.clone());
        }
        let choice = Expr::new(
            TY_INT_ID,
            ExprKind::Branch {
                condition: flag,
                yes: term.clone(),
                no: term.clone(),
            },
        );
        assert!(choice.needs_split());
        assert!(!add(term.clone(), choice).needs_split());
        let optional = load(nullable(TY_INT_ID), OP_LOAD_PARAM, 2, 0);
        let fallback = Expr::new(
            TY_INT_ID,
            ExprKind::Coalesce {
                left: optional,
                right: term.clone(),
            },
        );
        assert!(add(fallback.clone(), term.clone()).needs_split());
        assert!(!add(term, fallback).needs_split());
    }

    #[test]
    fn shared_registers_must_dominate_each_use() -> Result<(), LoadError> {
        let types = Types::default().encode(BundleRole::App)?;
        let input = load(TY_INT_ID, OP_LOAD_PARAM, 0, 0);
        let choice = || {
            Expr::new(
                TY_INT_ID,
                ExprKind::Branch {
                    condition: load(TY_BOOL_ID, OP_LOAD_PARAM, 1, 0),
                    yes: input.clone(),
                    no: input.clone(),
                },
            )
        };
        let fallback = || {
            Expr::new(
                TY_INT_ID,
                ExprKind::Coalesce {
                    left: load(nullable(TY_INT_ID), OP_LOAD_PARAM, 2, 0),
                    right: input.clone(),
                },
            )
        };
        let codes = |root| -> Result<Vec<u8>, LoadError> {
            Ok(opcodes(ops(&app(&types, root)?, 0, BundleRole::App)?))
        };
        assert_eq!(
            codes(add(choice(), input.clone()))?,
            [
                OP_LOAD_PARAM,
                OP_BRANCH_FALSE,
                OP_LOAD_PARAM,
                OP_LOAD_PARAM,
                OP_PHI_MERGE,
                OP_LOAD_PARAM,
                OP_PURE_ARITH
            ]
        );
        assert_eq!(
            codes(add(input.clone(), choice()))?,
            [
                OP_LOAD_PARAM,
                OP_LOAD_PARAM,
                OP_BRANCH_FALSE,
                OP_SELECT,
                OP_SELECT,
                OP_PHI_MERGE,
                OP_PURE_ARITH
            ]
        );
        assert_eq!(
            codes(add(fallback(), input.clone()))?,
            [
                OP_LOAD_PARAM,
                OP_IS_NULL,
                OP_BRANCH_FALSE,
                OP_LOAD_PARAM,
                OP_UNWRAP_OPT,
                OP_PHI_MERGE,
                OP_LOAD_PARAM,
                OP_PURE_ARITH
            ]
        );
        assert_eq!(
            codes(add(input.clone(), fallback()))?,
            [
                OP_LOAD_PARAM,
                OP_LOAD_PARAM,
                OP_IS_NULL,
                OP_BRANCH_FALSE,
                OP_SELECT,
                OP_UNWRAP_OPT,
                OP_PHI_MERGE,
                OP_PURE_ARITH
            ]
        );
        Ok(())
    }

    #[test]
    fn dynamic_slots_follow_register_dominance() -> Result<(), LoadError> {
        let types = Types::default().encode(BundleRole::App)?;
        let ink = apply(
            TY_COLOR_ID,
            OP_PURE_COLOR_OP,
            COLOR_WITH_ALPHA,
            vec![
                load(TY_COLOR_ID, OP_LOAD_PARAM, 0, 0),
                bits(TY_NUMBER_ID, 0.5f64.to_bits()),
            ],
        );
        let choice = Expr::new(
            TY_COLOR_ID,
            ExprKind::Branch {
                condition: load(TY_BOOL_ID, OP_LOAD_PARAM, 1, 0),
                yes: ink.clone(),
                no: ink.clone(),
            },
        );
        let mix = apply(
            TY_COLOR_ID,
            OP_PURE_COLOR_OP,
            COLOR_MIX,
            vec![ink.clone(), ink, bits(TY_NUMBER_ID, 0.5f64.to_bits())],
        );
        for root in [choice, mix] {
            let encoded = app(&types, root)?;
            let mut admission = fret_loader::StaticAdmissionSummary::default();
            encoded.count_dynamic_slots(BundleRole::App, std::iter::empty(), &mut admission)?;
            assert_eq!(admission.dynamic_ink_slots, 2);
        }
        Ok(())
    }

    #[test]
    fn directory_and_source_operands_are_deterministic() -> Result<(), LoadError> {
        let types = Types::default().encode(BundleRole::App)?;
        assert_eq!(
            encode(&[], &types, BundleRole::App, false)?,
            EncodedDags::default()
        );
        let dags = [
            dag(bits(TY_U64_ID, u64::MAX)),
            dag(load(TY_NUMBER_ID, OP_LOAD_TOKEN, 17, 26)),
            dag(string("exact")),
        ];
        let output = encode(&dags, &types, BundleRole::App, false)?;
        assert_eq!(encode(&dags, &types, BundleRole::App, false)?, output);
        assert_eq!(
            verify_flat_expr_dag_directory(&output.bytes, BundleRole::App),
            Ok((3, 64))
        );
        let read = SafeBytes(&output.bytes);
        assert_eq!(read.u16_le(HEADER_LEN + 10), Some(23));
        assert_eq!(read.u32_le(HEADER_LEN + 12), Some(0));
        assert_eq!(read.u32_le(HEADER_LEN + DESC_LEN * 2 + 12), Some(1));
        assert_eq!(
            output.constants,
            vec![
                EncodedConstant {
                    ty: TY_U64_ID,
                    value: Constant::Bits(u64::MAX)
                },
                EncodedConstant {
                    ty: TY_STRING_ID,
                    value: Constant::String("exact".to_owned())
                },
            ]
        );
        assert_eq!(
            output.sources.get(1).and_then(|dag| dag.first()),
            Some(&EncodedSource {
                opcode: OP_LOAD_TOKEN,
                a: 17,
                b: 26,
                ty: TY_NUMBER_ID
            })
        );
        let token = SafeBytes(ops(&output, 1, BundleRole::App)?);
        assert_eq!(
            (token.u8_at(0), token.u16_le(2), token.u16_le(4)),
            (Some(OP_LOAD_TOKEN), Some(17), Some(26))
        );
        Ok(())
    }

    #[test]
    fn coalesce_branches_on_outer_null_and_promotes_fallback() -> Result<(), LoadError> {
        let mut types = Types::default();
        let secret = register(types.secret(TY_STRING_ID))?;
        let encoded = types.encode(BundleRole::App)?;
        let expr = Expr::new(
            secret,
            ExprKind::Coalesce {
                left: load(nullable(secret), OP_LOAD_EXTERN, 19, 0),
                right: string("fallback"),
            },
        );
        let output = app(&encoded, expr)?;
        let raw = ops(&output, 0, BundleRole::App)?;
        assert_eq!(
            opcodes(raw),
            [
                OP_LOAD_EXTERN,
                OP_IS_NULL,
                OP_BRANCH_FALSE,
                OP_CONST_SCALAR,
                OP_WRAP_SECRET,
                OP_UNWRAP_OPT,
                OP_PHI_MERGE
            ]
        );
        let read = SafeBytes(raw);
        assert_eq!(read.u8_at(2 * OP_LEN + 1), Some(1));
        assert_eq!(
            (read.u16_le(2 * OP_LEN + 4), read.u16_le(2 * OP_LEN + 6)),
            (Some(2), Some(1))
        );
        assert_eq!(read.u16_le(4 * OP_LEN + 4), encoded.id(secret));
        assert_eq!(read.u16_le(6 * OP_LEN + 6), Some(2));
        Ok(())
    }

    #[test]
    fn ternary_lifts_nullable_secret_and_pads_reused_arms() -> Result<(), LoadError> {
        let mut types = Types::default();
        let secret = register(types.secret(TY_STRING_ID))?;
        let inner_optional = register(types.secret(nullable(TY_STRING_ID)))?;
        let types = types.encode(BundleRole::App)?;
        let expr = Expr::new(
            inner_optional,
            ExprKind::Branch {
                condition: load(TY_BOOL_ID, OP_LOAD_PARAM, 42, 0),
                yes: load(inner_optional, OP_LOAD_EXTERN, 2, 0),
                no: load(nullable(secret), OP_LOAD_EXTERN, 3, 0),
            },
        );
        let output = app(&types, expr)?;
        assert_eq!(
            opcodes(ops(&output, 0, BundleRole::App)?),
            [
                OP_LOAD_PARAM,
                OP_BRANCH_FALSE,
                OP_LOAD_EXTERN,
                OP_LOAD_EXTERN,
                OP_WRAP_SECRET,
                OP_PHI_MERGE
            ]
        );

        let mut builder = Builder::new(&types, DagOwnerKind::AppComponent);
        let cond = builder.constant(TY_BOOL_ID, &Constant::Bits(1))?;
        let scope = builder.open_branch(cond, [TY_BOOL_ID; 2], TY_BOOL_ID)?;
        let yes = builder.finish_then(&scope, cond)?;
        builder.finish_branch(scope, yes, builder.ops.len(), cond)?;
        assert_eq!(builder.ops.get(1).map(|op| op.args), Some([0, 1, 1]));
        assert_eq!(builder.ops.get(4).map(|op| op.args), Some([2, 3, 1]));
        Ok(())
    }

    #[test]
    fn monadic_projection_is_branchless_and_flattens_secret_fields() -> Result<(), LoadError> {
        let mut types = Types::default();
        let secret_text = register(types.secret(TY_STRING_ID))?;
        let fields = register(types.tuple([TY_NUMBER_ID, nullable(secret_text)]))?;
        let secret_fields = register(types.secret(fields))?;
        let secret_optional_fields = register(types.secret(nullable(fields)))?;
        let secret_number = register(types.secret(TY_NUMBER_ID))?;
        let secret_optional_text = register(types.secret(nullable(TY_STRING_ID)))?;
        let types = types.encode(BundleRole::App)?;

        for (receiver, index, optional, ty) in [
            (secret_fields, 0, false, secret_number),
            (secret_optional_fields, 1, true, secret_optional_text),
        ] {
            let output = app(
                &types,
                project(ty, load(receiver, OP_LOAD_EXTERN, 83, 0), index, optional),
            )?;
            let raw = ops(&output, 0, BundleRole::App)?;
            assert_eq!(opcodes(raw), [OP_LOAD_EXTERN, OP_FIELD_OR_TUPLE_GET]);
            let read = SafeBytes(raw);
            assert_eq!(read.u16_le(OP_LEN + 4), Some(index));
            assert_eq!(read.u16_le(OP_LEN + 6), types.id(ty));
        }
        let output = app(
            &types,
            project(
                secret_optional_text,
                load(nullable(secret_fields), OP_LOAD_EXTERN, 83, 0),
                1,
                true,
            ),
        )?;
        assert_eq!(
            opcodes(ops(&output, 0, BundleRole::App)?),
            [
                OP_LOAD_EXTERN,
                OP_IS_NULL,
                OP_BRANCH_FALSE,
                OP_CONST_SCALAR,
                OP_UNWRAP_OPT,
                OP_FIELD_OR_TUPLE_GET,
                OP_PHI_MERGE,
                OP_WRAP_SECRET
            ]
        );
        Ok(())
    }

    #[test]
    fn public_optional_chain_reads_receiver_once_and_preserves_exact_type() -> Result<(), LoadError>
    {
        let mut types = Types::default();
        let material = register(types.tuple([TY_STRING_ID]))?;
        let node = register(types.tuple([material]))?;
        let list = register(types.list(material))?;
        let types = types.encode(BundleRole::App)?;
        let material_expr = project(
            nullable(material),
            load(nullable(node), OP_LOAD_EXTERN, 33, 0),
            0,
            true,
        );
        let name = project(nullable(TY_STRING_ID), material_expr, 0, false);
        let output = app(&types, name)?;
        let codes = opcodes(ops(&output, 0, BundleRole::App)?);
        assert_eq!(
            codes.iter().filter(|&&code| code == OP_LOAD_EXTERN).count(),
            1
        );
        assert_eq!(
            codes.iter().filter(|&&code| code == OP_PHI_MERGE).count(),
            2
        );

        let output = app(
            &types,
            Expr::new(
                nullable(material),
                ExprKind::Index {
                    receiver: load(nullable(list), OP_LOAD_PARAM, 12, 0),
                    index: load(TY_INT_ID, OP_LOAD_STATE, 3, 0),
                    optional: true,
                },
            ),
        )?;
        assert_eq!(
            opcodes(ops(&output, 0, BundleRole::App)?),
            [
                OP_LOAD_PARAM,
                OP_IS_NULL,
                OP_BRANCH_FALSE,
                OP_CONST_SCALAR,
                OP_UNWRAP_OPT,
                OP_LOAD_STATE,
                OP_INDEX_LIST,
                OP_PHI_MERGE
            ]
        );
        Ok(())
    }

    #[test]
    fn format_and_rich_text_chain_across_public_and_secret_inputs() -> Result<(), LoadError> {
        let mut types = Types::default();
        let sec_number = register(types.secret(TY_NUMBER_ID))?;
        let sec_string = register(types.secret(TY_STRING_ID))?;
        let sec_span = register(types.secret(TY_RICH_SPAN_ID))?;
        let sec_rich = register(types.secret(TY_RICH_TEXT_ID))?;
        let span_list = register(types.list(TY_RICH_SPAN_ID))?;
        let types = types.encode(BundleRole::App)?;
        let formatted = Expr::new(
            sec_string,
            ExprKind::Format(vec![
                (string("HP "), None),
                (load(sec_number, OP_LOAD_EXTERN, 8, 0), Some(0)),
                (string("!"), None),
            ]),
        );
        let output = app(&types, formatted.clone())?;
        let raw = ops(&output, 0, BundleRole::App)?;
        assert_eq!(
            opcodes(raw),
            [
                OP_CONST_SCALAR,
                OP_FORMAT,
                OP_LOAD_EXTERN,
                OP_FORMAT,
                OP_CONST_SCALAR,
                OP_FORMAT
            ]
        );
        assert_eq!(
            SafeBytes(raw).u16_le(3 * OP_LEN + 6),
            Some(FMT_PRECISION_FLAG)
        );

        let plain = || apply(TY_RICH_SPAN_ID, OP_RICH_SPAN, 0, vec![string("public")]);
        let secret = apply(sec_span, OP_RICH_SPAN, 0, vec![formatted]);
        let output = app(
            &types,
            Expr::new(sec_rich, ExprKind::Rich(vec![plain(), plain(), secret])),
        )?;
        let raw = ops(&output, 0, BundleRole::App)?;
        let codes = opcodes(raw);
        assert_eq!(
            codes.get(..4),
            Some(
                [
                    OP_CONST_SCALAR,
                    OP_RICH_SPAN,
                    OP_RICH_SPAN,
                    OP_BUILD_RICH_TEXT
                ]
                .as_slice()
            )
        );
        assert_eq!(codes.last(), Some(&OP_BUILD_RICH_TEXT));
        assert_eq!(
            SafeBytes(raw).u8_at(3 * OP_LEN + 1).map(|flags| flags & 7),
            Some(0b110)
        );
        assert_eq!(
            SafeBytes(raw)
                .u8_at(raw.len() - OP_LEN + 1)
                .map(|flags| flags & 7),
            Some(0b011)
        );
        let empty = tuple(span_list, vec![]);
        let output = app(
            &types,
            apply(TY_RICH_TEXT_ID, OP_BUILD_RICH_TEXT, 0, vec![empty]),
        )?;
        assert_eq!(
            opcodes(ops(&output, 0, BundleRole::App)?),
            [OP_MAKE_COMPOSITE, OP_BUILD_RICH_TEXT]
        );
        assert_eq!(
            app(
                &types,
                Expr::new(
                    TY_STRING_ID,
                    ExprKind::Format(vec![(bits(TY_INT_ID, 1), Some(2))])
                )
            ),
            Err(INVALID)
        );
        Ok(())
    }

    #[test]
    fn enum_forms_preserve_full_variant_and_exact_payload() -> Result<(), LoadError> {
        let mut types = Types::default();
        let payload = register(types.tuple([TY_STRING_ID, TY_U64_ID]))?;
        let enum_ty = register(
            types.anonymous(
                NominalTypeKind::Enum,
                (0..302)
                    .map(|i| (i.to_string(), if i == 300 { TY_BOOL_ID } else { payload }))
                    .collect(),
            ),
        )?;
        let mut types = types.encode(BundleRole::App)?;
        let encoded_enum = types.id(enum_ty).ok_or(INVALID)?;
        types
            .units
            .get_mut(usize::from(encoded_enum - FIRST_NOMINAL_TYPE_ID))
            .ok_or(INVALID)?
            .insert(300);
        let unit = Expr::new(
            enum_ty,
            ExprKind::Enum {
                variant: 300,
                payload: None,
            },
        );
        let output = app(&types, unit.clone())?;
        assert_eq!(
            SafeBytes(ops(&output, 0, BundleRole::App)?).u16_le(4),
            Some(300)
        );
        let output = app(
            &types,
            apply(TY_BOOL_ID, OP_IS_VARIANT, 300, vec![unit.clone()]),
        )?;
        assert_eq!(
            opcodes(ops(&output, 0, BundleRole::App)?),
            [OP_MAKE_COMPOSITE, OP_IS_VARIANT]
        );
        assert_eq!(
            app(&types, apply(TY_BOOL_ID, OP_IS_VARIANT, 302, vec![unit])),
            Err(INVALID)
        );

        let value = Expr::new(
            enum_ty,
            ExprKind::Enum {
                variant: 301,
                payload: Some(tuple(payload, vec![string("p"), bits(TY_U64_ID, u64::MAX)])),
            },
        );
        let output = app(
            &types,
            Expr::new(
                TY_U64_ID,
                ExprKind::VariantPayload {
                    value,
                    variant: 301,
                    index: 2,
                },
            ),
        )?;
        let raw = ops(&output, 0, BundleRole::App)?;
        assert_eq!(
            opcodes(raw),
            [
                OP_CONST_SCALAR,
                OP_CONST_SCALAR,
                OP_MAKE_COMPOSITE,
                OP_MAKE_COMPOSITE,
                OP_VARIANT_PAYLOAD_GET
            ]
        );
        assert_eq!(SafeBytes(raw).u16_le(3 * OP_LEN + 6), Some(301));
        Ok(())
    }

    #[test]
    fn loader_infers_real_arithmetic_color_and_localization_operands() -> Result<(), LoadError> {
        let mut types = Types::default();
        let rgb = register(types.tuple([TY_NUMBER_ID; 3]))?;
        let args = register(types.tuple([TY_STRING_ID]))?;
        let types = types.encode(BundleRole::App)?;
        let number = |n: f64| bits(TY_NUMBER_ID, n.to_bits());
        let energy = load(TY_NUMBER_ID, OP_LOAD_EXTERN, 14, 0);
        let max = load(TY_NUMBER_ID, OP_LOAD_EXTERN, 15, 0);
        let divide = apply(
            TY_NUMBER_ID,
            OP_PURE_ARITH,
            ARITH_DIV,
            vec![energy, max.clone()],
        );
        let ratio = apply(TY_RATIO_ID, OP_PURE_ARITH, ARITH_RATIO, vec![divide]);
        let test = apply(TY_BOOL_ID, OP_PURE_ARITH, ARITH_GT, vec![max, number(0.0)]);
        let ternary = Expr::new(
            TY_RATIO_ID,
            ExprKind::Branch {
                condition: test,
                yes: ratio,
                no: bits(TY_RATIO_ID, 0),
            },
        );
        let dim = apply(
            TY_LENGTH_ID,
            OP_PURE_ARITH,
            ARITH_MUL,
            vec![
                load(TY_INT_ID, OP_LOAD_PARAM, 16, 0),
                bits(TY_LENGTH_ID, u64::from(14.0f32.to_bits())),
            ],
        );
        let color = apply(
            TY_COLOR_ID,
            OP_PURE_COLOR_OP,
            COLOR_LINEAR_RGBA,
            vec![
                tuple(
                    rgb,
                    vec![
                        load(TY_NUMBER_ID, OP_LOAD_TOKEN, 1, 0),
                        number(0.12),
                        number(0.04),
                    ],
                ),
                number(1.0),
            ],
        );
        let i18n = apply(
            TY_RICH_TEXT_ID,
            OP_LOAD_I18N,
            0,
            vec![bits(TY_U64_ID, 59), tuple(args, vec![string("Rift")])],
        );
        let mut output = encode(
            &[dag(ternary), dag(dim), dag(color), dag(i18n)],
            &types,
            BundleRole::App,
            false,
        )?;
        let raw = ops(&output, 3, BundleRole::App)?;
        assert_eq!(
            opcodes(raw),
            [OP_CONST_SCALAR, OP_MAKE_COMPOSITE, OP_LOAD_I18N]
        );
        assert_eq!(SafeBytes(raw).u16_le(2 * OP_LEN + 2), Some(59));
        // Tampering with the scalar mode fails the real verifier through inference.
        let (_, start) = verify_flat_expr_dag_directory(&output.bytes, BundleRole::App)?;
        *output
            .bytes
            .get_mut(start + 2 * OP_LEN + 6)
            .ok_or(INVALID)? = u8::MAX;
        assert_eq!(
            verify(&output, &types, BundleRole::App, false, &mut |_| {}),
            Err(INVALID)
        );
        Ok(())
    }

    #[test]
    fn loader_enforces_secret_firewall_and_mod_opcode_zones() -> Result<(), LoadError> {
        let mut app_types = Types::default();
        let sec = register(app_types.secret(TY_BOOL_ID))?;
        let inner_null = register(app_types.secret(nullable(TY_BOOL_ID)))?;
        let app_types = app_types.encode(BundleRole::App)?;
        let expr = Expr::new(
            TY_BOOL_ID,
            ExprKind::Branch {
                condition: load(sec, OP_LOAD_PARAM, 3, 0),
                yes: bits(TY_BOOL_ID, 1),
                no: bits(TY_BOOL_ID, 0),
            },
        );
        assert_eq!(app(&app_types, expr), Err(INVALID));
        let inner_null = load(inner_null, OP_LOAD_PARAM, 3, 0);
        let is_null = apply(TY_BOOL_ID, OP_IS_NULL, 0, vec![inner_null.clone()]);
        assert_eq!(app(&app_types, is_null), Err(INVALID));
        let coalesced = Expr::new(
            inner_null.ty,
            ExprKind::Coalesce {
                left: inner_null,
                right: bits(TY_BOOL_ID, 0),
            },
        );
        assert_eq!(app(&app_types, coalesced), Err(INVALID));

        let types = Types::default().encode(BundleRole::Mod)?;
        let mod_dag = |root| Dag {
            owner: DagOwnerKind::ModOverride,
            owner_id: 0,
            root,
        };
        let hdr = || mod_dag(load(TY_NUMBER_ID, OP_LOAD_TOKEN, 1, 0));
        encode(&[hdr()], &types, BundleRole::Mod, true)?;
        assert_eq!(
            encode(&[hdr()], &types, BundleRole::Mod, false),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
        assert_eq!(
            encode(
                &[mod_dag(load(TY_NUMBER_ID, OP_LOAD_EXTERN, 3, 0))],
                &types,
                BundleRole::Mod,
                true
            ),
            Err(LoadError::ModForbiddenBinarySection)
        );
        let clamp = apply(
            TY_SIZE_SPEC_ID,
            OP_CONSTRUCT_SIZE,
            0,
            vec![bits(TY_SIZE_SPEC_ID, 0); 3],
        );
        let fr = apply(
            TY_SIZE_SPEC_ID,
            OP_CONSTRUCT_SIZE,
            SIZE_FR,
            vec![bits(TY_NUMBER_ID, 2.0_f64.to_bits())],
        );
        let output = encode(
            &[mod_dag(clamp.clone()), mod_dag(fr)],
            &types,
            BundleRole::Mod,
            false,
        )?;
        let raw = ops(&output, 1, BundleRole::Mod)?;
        assert_eq!(opcodes(raw), [OP_CONST_SCALAR, OP_PURE_ARITH]);
        assert_eq!(
            SafeBytes(raw).u16_le(OP_LEN + 6),
            Some(ARITH_SIZE_MODE_BASE + SIZE_FR)
        );
        assert_eq!(
            opcodes(ops(&output, 0, BundleRole::Mod)?).last(),
            Some(&OP_PURE_CLAMP)
        );
        let output = app(&app_types, clamp)?;
        assert_eq!(
            opcodes(ops(&output, 0, BundleRole::App)?).last(),
            Some(&OP_CONSTRUCT_SIZE)
        );
        Ok(())
    }

    #[test]
    fn enforces_exact_operation_count_and_branch_depth_limits() -> Result<(), LoadError> {
        let types = Types::default().encode(BundleRole::App)?;
        let format = |count| {
            Expr::new(
                TY_STRING_ID,
                ExprKind::Format(
                    (0..count)
                        .map(|index| (string(&format!("s{index}")), None))
                        .collect(),
                ),
            )
        };
        assert_eq!(
            ops(&app(&types, format(MAX_DAG_LEN / 2))?, 0, BundleRole::App)?.len(),
            MAX_DAG_LEN * OP_LEN
        );
        assert_eq!(app(&types, format(MAX_DAG_LEN / 2 + 1)), Err(INVALID));
        let repeated = Expr::new(
            TY_STRING_ID,
            ExprKind::Format(vec![(string("s"), None); MAX_DAG_LEN / 2]),
        );
        assert_eq!(
            ops(&app(&types, repeated)?, 0, BundleRole::App)?.len(),
            (1 + MAX_DAG_LEN / 2) * OP_LEN
        );
        let nested = |count| {
            (0..count).fold(bits(TY_BOOL_ID, 0), |yes, _| {
                Expr::new(
                    TY_BOOL_ID,
                    ExprKind::Branch {
                        condition: bits(TY_BOOL_ID, 1),
                        yes,
                        no: bits(TY_BOOL_ID, 0),
                    },
                )
            })
        };
        app(&types, nested(MAX_BRANCH_DEPTH))?;
        assert_eq!(app(&types, nested(MAX_BRANCH_DEPTH + 1)), Err(INVALID));
        Ok(())
    }
}
