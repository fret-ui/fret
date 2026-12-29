//! ADR-0006 `Secret<T>` taint lattice and information-flow firewall over typed HIR.

use crate::model::Taint;
use crate::{
    CompilerDiagnostic,
    hir::{BodyHir, ExprId, HirExpr, HirNode, OwnerQualified},
    sema::{
        dot_member_name,
        types::{ConstValue, LENGTH_UNIT_PERCENT, PrimitiveType, TypeArena, TypeId},
        unwrap_group,
    },
};

/// Size axis provenance used by the secret text containment firewall.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Axis {
    /// Depends on intrinsic content size (`.fit`, `.auto`, omitted).
    Intrinsic,
    /// Relative to parent axis (`1fr`, `50%`, `.fill`, `clamp(..., 50%, ...)`).
    #[default]
    Parent,
    /// Determined independently of child content (fixed length, e.g. `120dp`, `24px`).
    Extrinsic,
}

impl Axis {
    /// Conservative meet across conditional branches (intrinsic wins over parent over extrinsic).
    pub const fn worst(self, other: Self) -> Self {
        match (self, other) {
            (Self::Intrinsic, _) | (_, Self::Intrinsic) => Self::Intrinsic,
            (Self::Parent, _) | (_, Self::Parent) => Self::Parent,
            (Self::Extrinsic, Self::Extrinsic) => Self::Extrinsic,
        }
    }
}

/// Pair of `(width, height)` axis provenance for secret text layout checks.
pub type Axes = (Axis, Axis);

/// Prohibited sink categories enforced by [`TaintFirewall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaintSink<'a> {
    /// `if`, ternary, `&&`, `||`, or `when` condition (`OuterSecret` rejected).
    ControlFlowCondition,
    /// `== null`, `!= null`, `??`, `if let`, `match`, or `choreography` scrutinee (`OuterSecret` rejected).
    DiscriminantOrNullCheck(&'a str),
    /// `for x in iterable`, list/record spread, list receiver (`OuterSecret` rejected).
    CollectionStructure(&'a str),
    /// `for ... key k`, `list[i]`, `find_key`/`contains`/`lookup` key (`ContainsSecret` and `OuterSecret` rejected).
    KeyOrIndex(&'a str),
    /// Built-in layout, geometry, paint, typography, or style property (`ContainsSecret` and `OuterSecret` rejected).
    StyleOrGeometryProp(&'a str),
    /// Layout/paint constructor (`linear_rgba`, `oklch`, `fr`, `clamp` on `Size`, gradients).
    LayoutOrPaintConstructor,
    /// Token slot initializer or theme override (`ContainsSecret` and `OuterSecret` rejected).
    TokenSlot,
    /// Skin selector argument (`ContainsSecret` and `OuterSecret` rejected).
    SkinSelector,
    /// `@command_context` entry (`OuterSecret` rejected).
    CommandContext,
    /// Public destination (action/event/prop/slot/var) receiving a tainted value.
    PublicDestination,
    /// Writable channel (`<=>`, `provide`, `consume`, `write_intent`) taint mismatch.
    WritableChannel,
    /// Secret text (`text`, `rich_text`, `TextInput`, `TextArea`) missing extrinsic width/height.
    SecretTextLayout,
}

/// Monotonic taint lattice and firewall verifier operating strictly on [`TypeArena`] and HIR spans.
#[derive(Debug, Default)]
pub struct TaintFirewall;

impl TaintFirewall {
    /// Monotonic lattice join: `Public < ContainsSecret < OuterSecret`.
    pub const fn join(a: Taint, b: Taint) -> Taint {
        match (a, b) {
            (Taint::OuterSecret, _) | (_, Taint::OuterSecret) => Taint::OuterSecret,
            (Taint::ContainsSecret, _) | (_, Taint::ContainsSecret) => Taint::ContainsSecret,
            (Taint::Public, Taint::Public) => Taint::Public,
        }
    }

    /// True if `taint` violates the given `sink`.
    pub const fn violates(sink: TaintSink<'_>, taint: Taint) -> bool {
        match sink {
            TaintSink::ControlFlowCondition
            | TaintSink::DiscriminantOrNullCheck(_)
            | TaintSink::CollectionStructure(_)
            | TaintSink::CommandContext => matches!(taint, Taint::OuterSecret),
            TaintSink::KeyOrIndex(_)
            | TaintSink::StyleOrGeometryProp(_)
            | TaintSink::LayoutOrPaintConstructor
            | TaintSink::TokenSlot
            | TaintSink::SkinSelector
            | TaintSink::PublicDestination
            | TaintSink::WritableChannel
            | TaintSink::SecretTextLayout => !matches!(taint, Taint::Public),
        }
    }

    /// Verifies that `ty` satisfies `sink`, pushing an `E501` diagnostic on violation.
    pub fn check_sink(
        types: &TypeArena,
        ty: TypeId,
        sink: TaintSink<'_>,
        path: &str,
        span: Option<(u32, u32)>,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> bool {
        let taint = types.taint(ty);
        if !Self::violates(sink, taint) {
            return true;
        }
        let diag = match sink {
            TaintSink::ControlFlowCondition => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                "a secret value cannot flow into a control-flow condition",
            )
            .with_suggestion(
                "Branch on a public value, such as a `Bool` flag or whether an optional `Secret<T>?` is present. The branch taken could reveal information about a secret.",
            ),
            TaintSink::DiscriminantOrNullCheck(label)
            | TaintSink::CollectionStructure(label)
            | TaintSink::KeyOrIndex(label)
            | TaintSink::StyleOrGeometryProp(label) => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                format!("a secret value cannot flow into {label}"),
            ),
            TaintSink::LayoutOrPaintConstructor => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                "secret input is forbidden in layout and paint constructors. Use a public value or a constant so size and paint cannot reveal information about the secret.",
            ),
            TaintSink::TokenSlot => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                "a secret value cannot flow into a token slot",
            ),
            TaintSink::SkinSelector => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                "a secret value cannot flow into a skin selector",
            ),
            TaintSink::CommandContext => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                "a secret value cannot flow into command context",
            ),
            TaintSink::PublicDestination => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                "expression type does not match its destination",
            )
            .with_suggestion(
                "Use a public value here. To carry the secret, declare the destination with a type that preserves its `Secret<T>` wrappers.",
            ),
            TaintSink::WritableChannel => CompilerDiagnostic::error(
                "E501",
                path,
                span,
                "a writable channel must match the exact declared type. Bind it to a channel with the same type, including every `Secret<T>` wrapper.",
            ),
            TaintSink::SecretTextLayout => Self::secret_text_layout_diagnostic(path, span),
        };
        diagnostics.push(diag);
        false
    }

    /// Verifies that a writable channel matches its declared type exactly.
    pub fn check_channel_taint(
        types: &TypeArena,
        actual: TypeId,
        expected: TypeId,
        path: &str,
        span: Option<(u32, u32)>,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> bool {
        if actual == expected || types.is_indeterminate(actual) || types.is_indeterminate(expected)
        {
            return true;
        }
        let (code, message) = if types.taint(actual) == types.taint(expected) {
            (
                "E407",
                "a writable channel must match the exact declared type",
            )
        } else {
            (
                "E501",
                "a writable channel must match the exact declared type, including every Secret wrapper",
            )
        };
        diagnostics.push(CompilerDiagnostic::error(code, path, span, message));
        false
    }

    /// Emits the canonical ADR-0006 secret text layout containment diagnostic (`E501`).
    pub fn secret_text_layout_diagnostic(
        path: &str,
        span: Option<(u32, u32)>,
    ) -> CompilerDiagnostic {
        CompilerDiagnostic::error(
            "E501",
            path,
            span,
            "secret text needs a width and height that are independent of its contents so its length cannot leak through layout bounds. \
             For single-line text, try `text(value, w: 120dp, truncate: true)`. For multiline text, set both dimensions, for example `w: 120dp, h: 48dp`. \
             If the size depends on a parent, bound that parent's size too. Fret enforces `overflow: .clip` on both axes. \
             `Secret<T>` redacts values in accessibility semantics, driver snapshots, and logs. Rendered pixels can still show the text.",
        )
    }

    /// Evaluates whether a secret text host's resolved `(width, height)` axes satisfy containment.
    ///
    /// Returns `Some((requires_parent_w, requires_parent_h))` on success, or `None` after emitting `E501`.
    pub fn require_secret_axes(
        axes: Axes,
        path: &str,
        span: Option<(u32, u32)>,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> Option<(bool, bool)> {
        let (width, height) = axes;
        if width == Axis::Intrinsic || height == Axis::Intrinsic {
            diagnostics.push(Self::secret_text_layout_diagnostic(path, span));
            return None;
        }
        Some((width == Axis::Parent, height == Axis::Parent))
    }

    /// Classifies an HIR sizing expression (`w`, `h`, or `size`) as extrinsic, parent-relative, or intrinsic.
    pub fn classify_axis_expr(
        body: &BodyHir,
        expr_id: ExprId,
        ty: TypeId,
        const_val: Option<&ConstValue>,
        types: &TypeArena,
        parent: Axis,
    ) -> Axis {
        let expr_id = unwrap_group(body, expr_id);
        // Check folded constant values first.
        if let Some(val) = const_val {
            return match val {
                ConstValue::Length { unit_tag, .. } if *unit_tag == LENGTH_UNIT_PERCENT => parent,
                ConstValue::Length { .. } => Axis::Extrinsic,
                _ => Axis::Intrinsic,
            };
        }
        let mut pending = vec![expr_id];
        let mut worst = Axis::Extrinsic;
        while let Some(id) = pending.pop() {
            let expr_id = unwrap_group(body, id);
            let Some(expr) = body.exprs().get(expr_id) else {
                worst = worst.worst(Axis::Intrinsic);
                continue;
            };
            let axis = match *expr {
                HirExpr::Literal(crate::hir::Literal::Length(sym)) => {
                    let text = body.text(sym).unwrap_or_default();
                    if text.ends_with('%') || text.ends_with("fr") {
                        parent
                    } else {
                        Axis::Extrinsic
                    }
                }
                HirExpr::Literal(crate::hir::Literal::Int(sym)) => {
                    if body.text(sym) == Some("0") {
                        Axis::Extrinsic
                    } else {
                        Axis::Intrinsic
                    }
                }
                HirExpr::DotMember { name, .. } => match body.text(name) {
                    Some("fill" | "split_lead") => parent,
                    Some("fit" | "auto" | "unbounded") => Axis::Intrinsic,
                    _ => Axis::Intrinsic,
                },
                HirExpr::Call { callee, args } => {
                    let callee_name =
                        crate::sema::body_path_string(body, callee).unwrap_or_default();
                    match callee_name.as_str() {
                        "fr" | "pct" => parent,
                        "flex_fit" => Axis::Intrinsic,
                        "clamp" => {
                            let arg_slice = args.get(body.args()).unwrap_or_default();

                            for arg in arg_slice.iter().rev() {
                                let sub = match *arg {
                                    crate::hir::HirArg::Value(e)
                                    | crate::hir::HirArg::Named(_, e) => e,
                                    _ => continue,
                                };
                                pending.push(sub);
                            }
                            continue;
                        }
                        _ => Self::axis_from_type(types, ty, parent),
                    }
                }
                HirExpr::Ternary {
                    then_expr,
                    else_expr,
                    ..
                } => {
                    pending.extend([else_expr, then_expr]);
                    continue;
                }
                HirExpr::Binary { lhs, rhs, .. } => {
                    pending.extend([rhs, lhs]);
                    continue;
                }
                _ => Self::axis_from_type(types, ty, parent),
            };
            worst = worst.worst(axis);
        }
        worst
    }

    fn axis_from_type(types: &TypeArena, ty: TypeId, parent: Axis) -> Axis {
        let stripped = types.strip_option(ty);
        let inner = types.secret_inner(stripped).unwrap_or(stripped);
        match types.as_primitive(inner) {
            Some(PrimitiveType::NonPercentLength) => Axis::Extrinsic,
            Some(PrimitiveType::Length) => parent,
            Some(PrimitiveType::Size) => Axis::Intrinsic,
            _ => Axis::Intrinsic,
        }
    }

    /// Computes child parent-axes propagated by a container node to its children.
    pub fn child_axes(
        tag: &str,
        body: &BodyHir,
        display_expr: Option<ExprId>,
        wrap_expr: Option<ExprId>,
        dir_expr: Option<ExprId>,
        node_axes: Axes,
        parent_axes: Axes,
    ) -> Axes {
        if display_expr.and_then(|e| dot_member_name(body, e)) == Some("contents") {
            return parent_axes;
        }
        let (w, h) = node_axes;
        let wraps = match wrap_expr {
            None => tag == "flow",
            Some(e) => {
                let e = unwrap_group(body, e);
                !matches!(
                    body.exprs().get(e),
                    Some(HirExpr::Literal(crate::hir::Literal::Bool(false)))
                ) && dot_member_name(body, e) != Some("nowrap")
            }
        };
        if wraps {
            return match tag {
                "row" => (w, Axis::Intrinsic),
                "col" => (Axis::Intrinsic, h),
                "flow" => match dir_expr.and_then(|e| dot_member_name(body, e)) {
                    Some("row") => (w, Axis::Intrinsic),
                    Some("col" | "column") => (Axis::Intrinsic, h),
                    _ => (Axis::Intrinsic, Axis::Intrinsic),
                },
                _ => (w, h),
            };
        }
        (w, h)
    }

    /// Records the field-level projection taint when projecting `member` from `receiver_ty`.
    ///
    /// - If `receiver_ty` is `Secret<Struct>`, the result is lifted into `Secret<FieldTy>`.
    /// - If `receiver_ty` is `Struct` (even if `ContainsSecret`), public fields stay `Public`
    ///   while `Secret<U>` fields keep their `Secret<U>` type.
    pub fn project_field_type(
        types: &mut TypeArena,
        receiver_ty: TypeId,
        field_ty: TypeId,
    ) -> Result<TypeId, super::types::TypeError> {
        let outer_opt = types.is_option(receiver_ty);
        let secret = types.secret_inner(receiver_ty);
        let inner_opt = secret.is_some_and(|inner| types.is_option(inner));
        let mut out = if inner_opt {
            types.option(field_ty)
        } else {
            field_ty
        };
        if secret.is_some() {
            out = types.lift_secret(out)?;
        }
        if outer_opt {
            out = types.option(out);
        }
        Ok(out)
    }
}

/// Summary of taint facts collected for one checked body.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BodyTaintFacts {
    /// Per-`ExprId` taint level indexed by `ExprId::index()`.
    pub expr_taints: Vec<Taint>,
    /// Nodes locked as secret-bearing text/input hosts.
    pub secret_hosts: Vec<OwnerQualified<HirNode>>,
    /// Whether secret text inside requires extrinsic parent `(width, height)`.
    pub layout_requirements: (bool, bool),
}
