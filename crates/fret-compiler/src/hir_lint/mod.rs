#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! Post-specialization checks. Unresolved visual facts are separate from configurable warnings.
use crate::{
    CompilerDiagnostic as Diagnostic, PackageRole, ResolvedLintConfig,
    hir::*,
    model::nodes::{Controller, RootController, native_property_allowed_for},
    query::{Inputs, PackageId},
    sema::{self, ConstValue as V, HirResolver, lut::ThemeSkinLut},
};
use std::collections::BTreeMap;
mod cascade;
mod component_contracts;
mod controls;
mod events;
mod frame;
mod keys;
mod projection;
mod surfaces;
use cascade::{Prop, Styles, Value};
mod craft;
mod fr_layout;
mod layout;
mod rtl;
mod security;
mod slots;
mod states;
mod usage;
mod values;
use values::*;

/// A static contrast check can fail, pass, or require a preview oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofStatus {
    /// All inspected states meet the contrast requirement.
    Proved,
    /// A concrete counterexample was found.
    Failed,
    /// The backdrop or guard domain cannot be bounded statically.
    Unknown,
}
/// One obligation for a preview or strict-profile consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    owner: OwnerId,
    expression: ExprId,
    status: ProofStatus,
}
impl Proof {
    /// Declaration containing the proof site.
    pub fn owner(&self) -> OwnerId {
        self.owner
    }
    /// Body-local site for the current source map.
    pub fn expression(&self) -> ExprId {
        self.expression
    }
    /// Result of the finite proof.
    pub fn status(&self) -> ProofStatus {
        self.status
    }
}
/// The diagnostic stream and proof results are independent of warning levels.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LintReport {
    pub(crate) diagnostics: Vec<Diagnostic>,
    proofs: Vec<Proof>,
}
impl LintReport {
    /// Canonical source diagnostics.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
    /// All static proof outcomes, including unresolved cases.
    pub fn proofs(&self) -> &[Proof] {
        &self.proofs
    }
}
/// Algebraic identities do not need design tokens.
pub fn is_identity(value: &str) -> bool {
    if value == ".transparent" {
        return true;
    }
    let Some((n, unit)) = sema::split_numeric(value) else {
        return false;
    };
    let Ok(n) = n.replace('_', "").parse::<f64>() else {
        return false;
    };
    match unit {
        "" | "px" | "dp" | "ms" | "deg" => n == 0.,
        "%" => n == 100.,
        "fr" => n == 1.,
        _ => false,
    }
}
fn contrast(fg: Option<&V>, bg: Option<&V>) -> ProofStatus {
    fn lum(value: Option<&V>) -> Option<f32> {
        let [r, g, b, a] = value?.as_linear_rgba()?;
        if a != 1. {
            return None;
        }
        Some(r * 0.2126 + g * 0.7152 + b * 0.0722)
    }
    match (lum(fg), lum(bg)) {
        (Some(a), Some(b)) if (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5 => ProofStatus::Proved,
        (Some(_), Some(_)) => ProofStatus::Failed,
        _ => ProofStatus::Unknown,
    }
}
fn place_index(b: &BodyHir, index: ExprId) -> Option<String> {
    let index = sema::unwrap_group(b, index);
    let value = match *b.exprs().get(index)? {
        HirExpr::Literal(Literal::Int(token)) => b.text(token)?.replace('_', ""),
        _ => sema::body_path_string(b, index)?,
    };
    Some(format!("[{value}]"))
}
fn read_place(b: &BodyHir, mut id: ExprId) -> Option<(ExprId, String)> {
    let mut fields = Vec::new();
    loop {
        let (base, part) = match *b.exprs().get(id)? {
            HirExpr::Field {
                base,
                field,
                optional: false,
                ..
            } => (base, format!(".{}", b.text(field)?)),
            HirExpr::Index {
                base,
                index,
                optional: false,
            } => (base, place_index(b, index).unwrap_or_else(|| "[…]".into())),
            _ => break,
        };
        fields.push(part);
        id = sema::unwrap_group(b, base);
    }
    let mut path = sema::body_path_string(b, id)?;
    for field in fields.into_iter().rev() {
        path.push_str(&field);
    }
    Some((id, path))
}
fn write_place(b: &BodyHir, block: Block) -> Option<String> {
    let mut path = read_place(b, result(b, block)?)?.1;
    for &s in b.block(block)? {
        match s {
            HirStmt::Control(Control::Field, f) => {
                let field = b.block(f)?.iter().find_map(|s| match *s {
                    HirStmt::Modifier(n) | HirStmt::Label(n) | HirStmt::Binder(n) => b.text(n),
                    _ => None,
                })?;
                path.push('.');
                path.push_str(field);
            }
            HirStmt::Control(Control::Index, block) => {
                path.push_str(&place_index(b, result(b, block)?)?)
            }
            _ => {}
        }
    }
    Some(path)
}
// Only a write to the projected place inside its change handler provides writeback.
fn writes_back(b: &BodyHir, node: &HirNode, name: &str, local: &str) -> bool {
    let mut pending = vec![(node.children, false, false)];
    while let Some((block, handler, write)) = pending.pop() {
        for &stmt in b.block(block).unwrap_or_default() {
            let HirStmt::Control(control, inner) = stmt else {
                continue;
            };
            match control {
                Control::On(_)
                    if block_name(b, inner).is_some_and(|event| {
                        event == "change" || event.strip_suffix("_change") == Some(name)
                    }) =>
                {
                    pending.push((inner, true, false))
                }
                Control::Set | Control::WriteIntent if handler => pending.push((inner, true, true)),
                Control::Place if write && write_place(b, inner).as_deref() == Some(local) => {
                    return true;
                }
                Control::Scope
                | Control::Handler
                | Control::Targets
                | Control::If
                | Control::IfLet
                | Control::Else
                | Control::Match
                | Control::Arm
                | Control::For => pending.push((inner, handler, write)),
                _ => {}
            }
        }
    }
    false
}

fn pointer_handler(event: &str) -> bool {
    event.starts_with("pointer_") || matches!(event, "press" | "activate" | "click" | "tap")
}
fn literal_arithmetic(b: &BodyHir, root: ExprId) -> bool {
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        match b.exprs().get(id) {
            Some(HirExpr::Literal(_)) => {}
            Some(HirExpr::Group(x) | HirExpr::Unary { expr: x, .. }) => pending.push(*x),
            Some(HirExpr::Binary { lhs, rhs, .. }) => pending.extend([*lhs, *rhs]),
            _ => return false,
        }
    }
    true
}
type VisualOrder = BTreeMap<(String, String, Option<(u32, u32)>), (u32, u32)>;
struct Walk<'a> {
    flows: &'a security::ComponentFlows,
    order: &'a mut VisualOrder,
    host: Option<(u32, u32)>,
    inputs: &'a Inputs,
    owner: OwnerId,
    b: &'a BodyHir,
    snapshot: &'a ModuleSnapshot,
    path: &'a str,
    levels: &'a ResolvedLintConfig,
    rtl: bool,
    wrapped: bool,
    wrapped_controller: Option<RootController>,
    report: &'a mut LintReport,
    blocked: Vec<bool>,
    lut: &'a ThemeSkinLut<u32>,
    inks: Vec<Vec<surfaces::Ink>>,
    contexts: Vec<fr_layout::ContextEnv>,
    themed_tokens: bool,
}
impl Walk<'_> {
    fn lint<T: BodyRecord + Mapped>(&mut self, id: Handle<T>, code: &str, msg: &str) {
        let span = sema::checked_span(self.snapshot, self.owner, id);
        if let Some(diagnostic) = Diagnostic::from_lint(self.levels, code, self.path, span, msg) {
            let host = match code {
                "hover_overrides_selection_state"
                | "pressed_shadowed_by_selection"
                | "pressed_shadowed_by_state"
                | "border_color_masked_by_gradient" => self.host,
                "dead_disabled_child_color" => sema::owner_span(self.snapshot, self.owner),
                _ => None,
            };
            if let Some(host) = host {
                self.order.insert(
                    (diagnostic.path.clone(), diagnostic.code.clone(), span),
                    host,
                );
            }
            self.report.diagnostics.push(diagnostic);
        }
    }
    fn keyword(&mut self, e: ExprId, key: &str, dot: &str, cases: &[&str]) {
        let choices = cases
            .iter()
            .map(|name| format!(".{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.report.diagnostics.push(Diagnostic::error(
            "E205",
            self.path,
            sema::checked_span(self.snapshot, self.owner, e),
            format!("invalid .{dot} for `{key}`; expected one of {choices}"),
        ));
    }
    fn unknown_prop(&mut self, id: Handle<HirAttr>, name: &str) {
        let mut d = Diagnostic::error(
            "E205",
            self.path,
            sema::checked_span(self.snapshot, self.owner, id),
            format!("unknown built-in property `{name}`"),
        );
        if let Some(hint) = fret_loader::schema::AuthoringSchema::css_migration_hint(name) {
            d = d.with_suggestion(hint);
        }
        self.report.diagnostics.push(d);
    }
    fn property(&mut self, id: Handle<HirAttr>, name: &str, expr: ExprId) {
        let b = self.b;
        self.craft_property(name, expr);
        self.design_value(id, name, expr);
        if matches!(
            name,
            "labelled_by"
                | "described_by"
                | "aria_labelled_by"
                | "aria_described_by"
                | "aria_labelledby"
                | "aria_describedby"
                | "aria_errormessage"
        ) && (branches(b, expr).iter().any(|&e| {
            matches!(
                b.exprs().get(e),
                Some(
                    HirExpr::Literal(Literal::Str(_) | Literal::RawStr(_)) | HirExpr::FmtString(_)
                )
            )
        }) || self.inputs.typed.get(&self.owner).and_then(|t| {
            t.types
                .as_primitive(t.types.strip_option(t.expr_type(expr)?))
        }) == Some(sema::types::PrimitiveType::String))
        {
            self.lint(
                expr,
                "invalid_a11y_relation_ref",
                "accessibility relations require a scoped &handle reference",
            );
        }
        self.physical_edge(id, name, expr);
    }
    fn physical_edge(&mut self, id: Handle<HirAttr>, name: &str, expr: ExprId) {
        let b = self.b;
        if self.rtl
            && (self.owner.local.kind != ItemKind::Skin || self.public())
            && rtl::physical_edge(b, name, expr)
        {
            self.lint(
                id,
                "physical_edge_in_rtl_project",
                "use a logical start or end edge for this RTL layout",
            );
        }
    }
    fn is_non_null_scalar_literal(b: &BodyHir, expr: ExprId) -> bool {
        let expr = sema::unwrap_group(b, expr);
        match b.exprs().get(expr) {
            Some(HirExpr::Literal(
                Literal::Bool(_)
                | Literal::Int(_)
                | Literal::U64(_)
                | Literal::Float(_)
                | Literal::Str(_)
                | Literal::RawStr(_),
            )) => true,
            Some(HirExpr::Unary {
                op: UnaryOp::Negate,
                expr: inner,
            }) => matches!(
                b.exprs().get(sema::unwrap_group(b, *inner)),
                Some(HirExpr::Literal(Literal::Int(_) | Literal::Float(_)))
            ),
            _ => false,
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn readonly_inout(
        &mut self,
        node: &HirNode,
        attr: Handle<HirAttr>,
        name: &str,
        expr: ExprId,
        kind: InoutKind,
        callee: &sema::ComponentContract,
        resolver: &mut HirResolver<'_>,
    ) {
        let b = self.b;
        let expr = sema::unwrap_group(b, expr);
        if let Some((root, local)) = read_place(b, expr)
            && self
                .inputs
                .typed
                .get(&self.owner)
                .is_some_and(|body| body.writable_reads.contains(&root))
        {
            if !writes_back(b, node, name, &local) {
                self.lint(
                    attr,
                    "W_READONLY_INOUT_BINDING",
                    &format!("one-way input disables writeback, use `{name} <=> {local}`"),
                );
            }
        } else if kind == InoutKind::LocalState
            && resolver
                .eval_const_expr(self.owner, b, expr, &BTreeMap::new(), None)
                .is_some()
        {
            self.lint(attr, "W_READONLY_INOUT_BINDING", &format!("constant input locks `{name}`, omit it for local state or bind writable state with <=>"));
        } else if kind == InoutKind::Relay && Self::is_non_null_scalar_literal(b, expr) {
            let default_name = format!("default_{name}");
            if callee.parameters.contains_key(&default_name) {
                self.lint(
                    attr,
                    "W_READONLY_INOUT_BINDING",
                    &format!(
                        "constant input locks `{name}` into read-only mode; pass `{default_name}:` for an initial value or bind writable state with `{name} <=>`"
                    ),
                );
            }
        }
    }
    fn node(
        &mut self,
        id: NodeId,
        node: &HirNode,
        resolver: &mut HirResolver<'_>,
        parent: layout::Context,
    ) -> layout::Context {
        let b = self.b;
        let tag = sema::nominal_name(b, node.tag).unwrap_or_default();
        let package_rtl = self.rtl;
        let callee = resolver
            .universe
            .resolve(self.owner.file, &tag)
            .and_then(|s| resolver.universe.component_contract(s.owner));
        if let Some(target) = resolver.universe.resolve(self.owner.file, &tag)
            && callee.is_some()
        {
            self.slot_fills(node, target.owner, resolver);
        }
        let mut props = BTreeMap::new();
        let mut property_occurrences = Vec::new();
        let mut rule_property_occurrences = Vec::new();
        let mut click = false;
        let mut pointer = false;

        let mut has_slot = false;
        let mut spread = false;
        let mut content = None;
        let mut routed = false;

        let mut actual_value = None;
        for top in b.block(node.children).unwrap_or_default() {
            let (in_actuals, slice) = match *top {
                HirStmt::Control(Control::Actuals, inner) => {
                    (true, b.block(inner).unwrap_or_default())
                }
                HirStmt::Control(Control::Scope, inner) => {
                    (false, b.block(inner).unwrap_or_default())
                }
                _ => (false, std::slice::from_ref(top)),
            };
            for &st in slice {
                match st {
                    HirStmt::Slot(_) => has_slot = true,
                    HirStmt::Attr(a) => {
                        spread |= matches!(b.attrs().get(a), Some(HirAttr::Spread(_)));
                        if let Some(&HirAttr::Property(k, e)) = b.attrs().get(a) {
                            let name = k.and_then(|k| b.text(k)).unwrap_or(&tag);
                            if matches!(name, "text" | "content" | "value") {
                                content = Some(e);
                            }
                            if k.is_none() && tag == "spacer" {
                                self.craft_property("w", e);
                            }
                            if name == "text" || crate::lint_facts::UI_COPY_ARGS.contains(&name) {
                                self.copy(
                                    e,
                                    false,
                                    matches!(name, "text" | "a11y_label"),
                                    &mut 256,
                                );
                            }
                        }
                        if let Some(&HirAttr::Property(Some(k), e)) = b.attrs().get(a) {
                            let name = b.text(k).unwrap_or_default();
                            if callee.is_none_or(|c| !c.parameters.contains_key(name)) {
                                if in_actuals && name == "value" {
                                    actual_value = Some(a);
                                }
                                props.insert(name, (a, e));
                                property_occurrences.push((name, a, e));
                            } else if let Some(sym) =
                                resolver.universe.resolve(self.owner.file, &tag)
                            {
                                if let Some(callee_contract) = callee
                                    && let Some(kind) = callee_contract
                                        .parameters
                                        .get(name)
                                        .and_then(|param| param.inout_kind)
                                {
                                    self.readonly_inout(
                                        node,
                                        a,
                                        name,
                                        e,
                                        kind,
                                        callee_contract,
                                        resolver,
                                    );
                                }
                                self.param_value(a, sym.owner, name, e, resolver);
                            }
                        }
                    }
                    HirStmt::Attach(a) => {
                        if let Some(a) = b.attachments().get(a)
                            && a.kind
                                == AttachmentKind::Directive(
                                    fret_syntax::BuiltinDirective::VisualFrom,
                                )
                        {
                            routed |= a.args.get(b.args()).unwrap_or_default().iter().any(|arg| {
                                let HirArg::Value(e) = *arg else { return false };
                                matches!(
                                    sema::dot_member_name(b, e),
                                    Some("hover" | "focus_visible" | "pressed")
                                )
                            });
                        }
                    }
                    HirStmt::Rule(_) | HirStmt::SkinMatch(_) => {
                        let mut rules = sema::rule_blocks(b, st);
                        while let Some(effects) = rules.pop() {
                            for &stmt in b.block(effects).unwrap_or_default() {
                                match stmt {
                                    HirStmt::Rule(_) | HirStmt::SkinMatch(_) => {
                                        rules.extend(sema::rule_blocks(b, stmt))
                                    }
                                    HirStmt::Control(Control::Scope, a) => rules.push(a),
                                    HirStmt::Attr(a) => {
                                        if let Some(&HirAttr::Property(Some(k), e)) =
                                            b.attrs().get(a)
                                        {
                                            let name = b.text(k).unwrap_or_default();
                                            self.property(a, name, e);
                                            rule_property_occurrences.push((a, name));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    HirStmt::Control(Control::On(_), block) => {
                        for s in b.block(block).unwrap_or_default() {
                            if let HirStmt::Label(n) = *s {
                                click |= b.text(n) == Some("click");
                                pointer |= b.text(n).is_some_and(pointer_handler);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let controller = callee.map_or(Some(tag.as_str()), |c| {
            c.wraps.as_ref().map(|w| w.path.as_str())
        });
        self.host = sema::checked_span(self.snapshot, self.owner, id);
        let styles = Styles::collect(
            resolver.universe,
            self.owner,
            b,
            node.children,
            props.get("skin").map(|v| v.1),
        );
        self.state_rules(&styles, tag == "icon");
        self.node_contract(id, &tag, node, &props, resolver);
        let mut context = self.layout(id, &tag, &props, parent, spread, pointer, resolver);
        self.rtl = package_rtl && !context.ltr;
        // A forwarded root without its own `wraps` can acquire its controller
        // from its caller. Closed native surfaces check properties against
        // their resolved element and root controller schema.
        let is_root = sema::component::component_body_block(b)
            .and_then(|block| b.block(block))
            .is_some_and(|s| s.contains(&HirStmt::Node(id)));
        let has_part = part(b, node).is_some();
        let node_wrapped = if is_root {
            self.wrapped_controller
        } else if matches!(self.wrapped_controller, Some(RootController::Host)) && has_part {
            Some(RootController::Host)
        } else {
            None
        };
        let native = callee.is_none() && (!spread || self.wrapped_controller.is_some());
        if native {
            for (attribute, name) in rule_property_occurrences {
                if native_property_allowed_for(&tag, node_wrapped, name) == Some(false) {
                    self.unknown_prop(attribute, name);
                }
            }
        }
        let mut uncertain_contrast = spread
            || props.keys().any(|name| {
                matches!(
                    *name,
                    "gradient" | "bg_image" | "material" | "skin" | "opacity"
                )
            })
            || self.themed_tokens;
        for &(name, a, e) in &property_occurrences {
            uncertain_contrast |= matches!(name, "gradient" | "bg_image" | "material" | "skin")
                || name == "opacity"
                    && !matches!(
                        b.exprs().get(e),
                        Some(HirExpr::Literal(Literal::Float(_) | Literal::Int(_)))
                    );
            self.property(a, name, e);
            if native {
                if let Some(cases) = crate::model::nodes::builtin_property_keywords(name)
                    && name != "dir"
                    && let Some(dot) = sema::dot_member_name(b, e)
                    && !cases.contains(&dot)
                {
                    self.keyword(e, name, dot, cases);
                }
                if matches!(
                    tag.as_str(),
                    "row" | "col" | "flow" | "grid" | "grid_lanes" | "stack" | "frame"
                ) && name == "src"
                {
                    self.report.diagnostics.push(Diagnostic::error(
                        "E205",
                        self.path,
                        sema::checked_span(self.snapshot, self.owner, a),
                        "use `bg_image` to paint an image on a layout container",
                    ));
                } else if !(name == "value" && actual_value == Some(a))
                    && native_property_allowed_for(&tag, node_wrapped, name) == Some(false)
                {
                    let mut d = Diagnostic::error(
                        "E205",
                        self.path,
                        sema::checked_span(self.snapshot, self.owner, a),
                        format!("unknown built-in property `{name}`"),
                    );
                    if let Some(hint) =
                        fret_loader::schema::AuthoringSchema::css_migration_hint(name)
                    {
                        d = d.with_suggestion(hint);
                    }
                    self.report.diagnostics.push(d);
                }
            }
        }
        if !b.rules().is_empty() {
            uncertain_contrast = true;
        }
        self.frame(id, &tag, node, resolver);
        self.control(id, &tag, &props, &mut context);
        self.component_call_contracts(
            id,
            &tag,
            node,
            callee,
            is_root,
            click,
            parent,
            &mut context,
            resolver,
        );
        self.edits(node, callee, resolver);
        self.projection(id, &tag, &styles, parent, &mut context, spread);
        self.surfaces(id, node, callee, parent, &context, resolver);
        self.virtual_rows(node, callee, resolver);
        self.craft_node(id, &tag, controller, &props, pointer);
        let interactive = click
            || Controller::for_node_tag(&tag).is_some()
            || callee.is_some_and(|c| c.wraps.is_some());
        if routed && interactive {
            self.lint(id,"visual_from_shadows_interactive_pseudo","project the state onto a non-interactive container so this control retains its own hover, press and focus feedback");
        }
        let definite = |key: &str| {
            props.get(key).is_some_and(|&(_, e)| {
                matches!(b.exprs().get(e), Some(HirExpr::Literal(Literal::Length(_))))
            })
        };
        if let Some(&(_, a)) = props.get("aspect_ratio")
            && (definite("w") || definite("size"))
            && (definite("h") || definite("size"))
        {
            self.lint(
                a,
                "aspect_ratio_overconstrained",
                "both axes already have definite sizes, so aspect_ratio cannot derive either axis",
            );
        }
        if tag == "text" {
            let dot = |key: &str| sema::dot_member_name(b, props.get(key)?.1);
            let truncated = props.get("truncate").is_some_and(|&(_, e)| {
                matches!(
                    b.exprs().get(e),
                    Some(HirExpr::Literal(Literal::Bool(true)))
                )
            }) || matches!(dot("truncate"), Some("ellipsis" | "middle"));
            let multiline = props
                .get("max_lines")
                .and_then(|&(_, e)| {
                    resolver
                        .eval_const_expr(self.owner, b, e, &BTreeMap::new(), None)?
                        .as_f64()
                })
                .map_or_else(
                    || {
                        let has_break = content.is_some_and(|e| match b.exprs().get(e) {
                            Some(HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) => b
                                .text(*k)
                                .and_then(sema::decode_literal_string)
                                .is_some_and(|s| s.contains(['\r', '\n'])),
                            _ => false,
                        });
                        !truncated
                            && (has_break
                                || dot("overflow").or_else(|| dot("overflow_y")) == Some("clip")
                                    && dot("overflow_wrap") == Some("anywhere"))
                    },
                    |n| n > 1.,
                );
            if !multiline
                && styles.props.iter().any(|p| {
                    (p.key == "self_align_y"
                        || parent.inline && matches!(p.key, "self_align" | "self_cross_align"))
                        && p.val.dot() == Some("stretch")
                })
            {
                self.lint(
                    id,
                    "stretched_text_leaf",
                    "use self_align_y: .center or center the intrinsic text in a parent container",
                );
            }
            if !multiline && styles.axis("h").is_some_and(layout::fixed_height)
                || !multiline
                    && styles
                        .props
                        .iter()
                        .any(|p| p.key == "h" && p.mask != u64::MAX && layout::fixed_height(p.val))
            {
                self.lint(
                    id,
                    "fixed_height_text_leaf",
                    "size a parent container and center the intrinsic text leaf within it",
                );
            }
        }
        let resolved = callee.map_or(tag.as_str(), |c| c.name.as_str());
        let icon = match resolved {
            "button" => {
                !has_slot && !props.contains_key("label") && surfaces::content_count(b, node) == 0
            }
            "IconButton" => true,
            "Button" => styles.get("size").and_then(Value::dot) == Some("Icon"),
            _ => false,
        };
        if icon && styles.axis("w").is_some() != styles.axis("h").is_some() {
            self.lint(
                id,
                "non_square_icon_button",
                "set both w and h on an icon button or inherit both dimensions",
            );
        }
        let component = self
            .snapshot
            .item_id(self.owner.local)
            .and_then(|h| self.snapshot.items().name(h));
        let disallowed = self.inputs.scopes.get(&self.owner.file).is_some_and(|s| {
            self.inputs
                .specs
                .get(&s.package)
                .is_some_and(|spec| spec.role == PackageRole::Library)
                || s.resolve("Button").is_some()
                || s.resolve("IconButton").is_some()
        });
        if (click && matches!(tag.as_str(), "row" | "col" | "frame")
            || tag == "button" && disallowed)
            && !matches!(component, Some("Button" | "IconButton"))
            // This authoring rule targets raw shells, excluding named visual subparts.
            && matches!(part(b, node), None | Some("root"))
            && wire_role(b, node).is_none()
            && !(is_root
                && matches!(
                    self.wrapped_controller,
                    Some(RootController::Native(
                        Controller::Button
                            | Controller::HoldButton
                            | Controller::Toggle
                            | Controller::Checkbox
                            | Controller::Switch
                            | Controller::Rating
                            | Controller::MenuItem
                            | Controller::MenuItemCheckbox
                            | Controller::MenuItemRadio
                            | Controller::InputCapture
                    ))
                ))
        {
            self.lint(
                id,
                "no_raw_interactive_shell",
                "use Button, IconButton or a headless controller for this interactive surface",
            );
        }
        let mut fold = |key: &str| {
            resolver.eval_const_expr(self.owner, b, props.get(key)?.1, &BTreeMap::new(), None)
        };
        let bg = fold("bg");
        let fg = fold("color");
        let rendered = self.rendered_ink(parent, node, resolver);
        context.ink = rendered;
        if let Some(expression) = props
            .get("color")
            .or_else(|| props.get("bg"))
            .or_else(|| props.get("gradient"))
            .map(|(_, e)| *e)
            .or_else(|| {
                rendered
                    .and_then(|_| first_arg(b, node))
                    .filter(|_| matches!(tag.as_str(), "text" | "rich_text"))
            })
        {
            let status = if !matches!(tag.as_str(), "text" | "rich_text" | "icon")
                && !props.contains_key("color")
            {
                ProofStatus::Unknown
            } else if let Some(inks) = rendered.and_then(|i| self.inks.get(i)) {
                surfaces::proof(inks)
            } else if uncertain_contrast {
                ProofStatus::Unknown
            } else {
                contrast(fg.as_ref(), bg.as_ref())
            };
            self.report.proofs.push(Proof {
                owner: self.owner,
                expression,
                status,
            });
        }
        self.rtl = package_rtl;
        context
    }
    fn run(&mut self, resolver: &mut HirResolver<'_>) {
        self.security(resolver);
        if self.owner.local.kind == ItemKind::Struct && self.public() {
            let b = self.b;
            for s in b.stmts() {
                if let HirStmt::Declare(Declaration::Field, a) = *s
                    && let Some(k) = block_name(b, a)
                    && matches!(
                        k,
                        "variant"
                            | "tone"
                            | "size"
                            | "severity"
                            | "intent"
                            | "placement"
                            | "orientation"
                            | "activation"
                            | "kind"
                            | "side"
                            | "presentation"
                            | "pattern"
                            | "appearance"
                    )
                    && let Some(t) = b
                        .block(a)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|x| match *x {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                    && let Ok(ty) = resolver.resolve_hir_type(self.owner, b, t, &BTreeMap::new())
                    && matches!(
                        resolver.types.as_primitive(resolver.types.strip_option(ty)),
                        Some(sema::types::PrimitiveType::String)
                    )
                {
                    self.report.diagnostics.extend(Diagnostic::from_lint(
                        self.levels,
                        "string_semantic_prop",
                        self.path,
                        self.statement_span(s),
                        format!("type the public `{k}` choice with an `export enum`"),
                    ));
                }
            }
        }
        if matches!(
            self.owner.local.kind,
            ItemKind::Fn
                | ItemKind::Const
                | ItemKind::State
                | ItemKind::Computed
                | ItemKind::Extern
                | ItemKind::Struct
        ) {
            return;
        }
        self.component_events();
        self.check_overlay_open_change_bool();
        self.shadow_state();
        self.keys();
        self.hit_paths(resolver);
        self.structure();
        let b = self.b;
        for (id, p) in b.params().iter() {
            self.semantic_choice(id, p, resolver);
            self.check_unitless_length_or_duration_prop(id, p, resolver);
            if let Some(e) = p.default
                && let Some(name) = b.text(p.name)
            {
                self.param_value(id, self.owner, name, e, resolver);
            }
            if b.text(p.name) == Some("high_contrast")
                && let Some(HirType::Named {
                    path,
                    nullable: false,
                    ..
                }) = p.ty.and_then(|t| b.types().get(t))
                && sema::nominal_name(b, *path).as_deref() == Some("Bool")
            {
                self.lint(
                    id,
                    "redundant_high_contrast_param",
                    "read $env.prefers_high_contrast or the theme contrast token directly",
                );
            }
        }
        if matches!(
            self.owner.local.kind,
            ItemKind::Skin | ItemKind::ModOverride
        ) {
            if self.owner.local.kind == ItemKind::Skin && self.public() {
                self.host = sema::owner_span(self.snapshot, self.owner);
                self.state_rules(
                    &Styles::collect(resolver.universe, self.owner, b, b.root().fields, None),
                    false,
                );
            }
            for (id, attr) in b.attrs().iter() {
                if let HirAttr::Property(Some(name), expr) = *attr {
                    let key = b.text(name).unwrap_or_default();
                    if self.owner.local.kind == ItemKind::ModOverride {
                        self.physical_edge(id, key, expr);
                        self.craft_property(key, expr);
                        continue;
                    }
                    if matches!(key, "min_w" | "max_w" | "min_h" | "max_h") {
                        self.unknown_prop(id, key);
                    }
                    self.property(id, key, expr);
                }
            }
        }
        let mut stack = vec![(b.root().fields, layout::Context::default(), false)];
        while let Some((block, parent, in_row)) = stack.pop() {
            for &stmt in b.block(block).unwrap_or_default() {
                if in_row {
                    let expr = match stmt {
                        HirStmt::Expr(e) => Some(e),
                        HirStmt::Attr(id) => match b.attrs().get(id) {
                            Some(HirAttr::Property(_, e)) => Some(*e),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(expr) = expr {
                        sema::expr::visit_expr(b, expr, |id, value| {
                            if let HirExpr::Call { callee, .. } = value
                                && matches!(
                                    sema::body_path_string(b, callee).as_deref(),
                                    Some("find_key" | "contains")
                                )
                            {
                                self.lint(id, "virtual_linear_lookup",
                                    "Use KeyedTable<K, V> and lookup(table, key) to avoid a list scan per virtual row");
                            }
                            false
                        });
                    }
                }
                match stmt {
                    HirStmt::Node(id) => {
                        if let Some(node) = b.nodes().get(id) {
                            let child = self.node(id, node, resolver, parent);
                            stack.push((node.children, child, in_row));
                        }
                    }
                    HirStmt::Control(Control::For, body) => {
                        self.list_loop(body, parent, resolver);
                        let mut child = parent;
                        child.repeated = true;
                        let virtualized = b.block(body).unwrap_or_default().iter().any(|s| {
                            let HirStmt::Control(Control::Source, src) = *s else {
                                return false;
                            };
                            b.block(src)
                                .unwrap_or_default()
                                .iter()
                                .any(|x| matches!(*x, HirStmt::Attach(id) if b.attachments().get(id).is_some_and(|a| a.kind == AttachmentKind::Directive(fret_syntax::BuiltinDirective::Virtual))))
                        });
                        if virtualized {
                            child.scroll = [false; 2];
                        }
                        stack.push((body, child, in_row || virtualized));
                    }
                    HirStmt::Forward(h) => {
                        if let Some(f) = b.forwards().get(h) {
                            stack.push((f.payload, parent, in_row));
                        }
                    }
                    HirStmt::Control(Control::Fill(_), a) => {
                        stack.push((a, self.fill_context(parent, a, resolver), in_row))
                    }
                    HirStmt::Control(
                        Control::On(_) | Control::Handler | Control::Source,
                        block,
                    ) => stack.push((block, parent, false)),
                    HirStmt::Control(_, block)
                    | HirStmt::ValueArm(block)
                    | HirStmt::Declare(_, block) => stack.push((block, parent, in_row)),
                    HirStmt::Slot(id) => {
                        if let Some(s) = b.slots().get(id) {
                            stack.push((s.contract, parent, in_row));
                        }
                    }
                    _ => {}
                }
            }
        }
        for stmt in b.stmts() {
            if let HirStmt::Motion(Motion::Play | Motion::Tween, block) = *stmt {
                self.exit_track(block, resolver);
            }
        }
        let is_mod = self
            .inputs
            .scopes
            .get(&self.owner.file)
            .and_then(|scope| self.inputs.specs.get(&scope.package))
            .is_some_and(|package| package.role == PackageRole::Mod);
        for (id, a) in b.attachments().iter() {
            use fret_syntax::BuiltinDirective::{Animation, Transition};
            if let AttachmentKind::Directive(d) = a.kind
                && matches!(d, Animation | fret_syntax::BuiltinDirective::Container)
                && let Some(schema) = fret_loader::schema::AuthoringSchema::directive(d.name())
            {
                for arg in a.args.get(b.args()).unwrap_or_default() {
                    if let HirArg::Named(k, e) = *arg
                        && let Some(key) = b.text(k)
                        && let Some(spec) = schema.argument(key)
                        && !spec.keywords().is_empty()
                        && let Some(dot) = sema::dot_member_name(b, e)
                        && !spec.keywords().contains(&dot)
                        && !spec.aliases().contains(&dot)
                    {
                        self.keyword(e, key, dot, spec.keywords());
                    }
                }
            }
            if !matches!(a.kind, AttachmentKind::Directive(Transition | Animation)) {
                continue;
            }
            if a.kind == AttachmentKind::Directive(Animation) {
                self.animation(id, a, resolver);
            }
            for arg in a.args.get(b.args()).unwrap_or_default() {
                if let HirArg::Named(k, e) = *arg
                    && b.text(k) == Some("duration")
                    && literal_arithmetic(b, e)
                    && let Some(V::FloatBits(ms)) =
                        resolver.eval_const_expr(self.owner, b, e, &BTreeMap::new(), None)
                    && f64::from_bits(ms) > 0.0
                    && !is_mod
                {
                    self.lint(
                        e,
                        "no_raw_duration",
                        "use a Duration token for nonzero transition or animation timing",
                    );
                }
            }
        }
    }
}

pub(crate) fn check(root: PackageId, i: &Inputs, lut: &ThemeSkinLut<u32>) -> LintReport {
    let mut report = LintReport::default();
    let mut order = VisualOrder::new();
    let u = i.universe();
    let mut resolver = HirResolver::new(&u);
    let Some(spec) = i.specs.get(&root) else {
        return report;
    };
    if let Some(library) = i.libraries.get(&root) {
        report.diagnostics.extend_from_slice(&library.diagnostics);
    }
    let defaults = ResolvedLintConfig::default();
    let levels = spec.manifest.as_ref().map_or(&defaults, |m| &m.lints);
    usage::check(spec, i, &resolver, levels, &mut report);
    let flows = security::component_flows(i, &mut resolver);
    for (&file, snapshot) in &i.snapshots {
        let Some(package) = i.scopes.get(&file).map(|scope| scope.package) else {
            continue;
        };
        let Some(package_spec) = i.specs.get(&package) else {
            continue;
        };
        let path = u.path(file);
        let levels = package_spec
            .manifest
            .as_ref()
            .map_or(&defaults, |m| &m.lints);
        let rtl = package_spec
            .manifest
            .as_deref()
            .is_some_and(crate::lint_facts::rtl_package);
        for (id, h) in snapshot.items().items().iter() {
            if !matches!(
                h.key.kind,
                ItemKind::Component
                    | ItemKind::Skin
                    | ItemKind::Keyframes
                    | ItemKind::ModOverride
                    | ItemKind::Fn
                    | ItemKind::Const
                    | ItemKind::State
                    | ItemKind::Computed
                    | ItemKind::Extern
                    | ItemKind::Struct
            ) {
                continue;
            }
            let Some(b) = snapshot.hir().body(id) else {
                continue;
            };
            let owner = OwnerId::new(file, h.key);
            if package != root && !i.dependency_lint_owners.contains(&owner) {
                continue;
            }
            let wrapped_controller = b.stmts().iter().find_map(|s| match *s {
                HirStmt::Wraps(e, _) => {
                    let path = sema::body_path_string(b, e)?;
                    Some(
                        Controller::for_tag(&path)
                            .map_or(RootController::Host, RootController::Native),
                    )
                }
                _ => None,
            });
            Walk {
                flows: &flows,
                inks: Vec::new(),
                contexts: Vec::new(),
                order: &mut order,
                host: sema::owner_span(snapshot, owner),
                inputs: i,
                owner,
                b,
                snapshot,
                path,
                levels,
                rtl,
                wrapped: wrapped_controller.is_some(),
                wrapped_controller,
                report: &mut report,
                lut,
                blocked: vec![false; b.nodes().values().len()],
                themed_tokens: lut.tokens.keys().any(|(theme, _)| theme.is_some())
                    || b.attachments().values().iter().any(|a| a.patch.is_some()),
            }
            .run(&mut resolver);
        }
    }
    for (&(_, owner), styles) in &lut.styles {
        if !spec.files.contains_key(&owner.file) {
            continue;
        }
        let Some(table) = lut.states.get(&owner) else {
            continue;
        };
        // The strict contrast oracle partitions at most sixteen independent guard regions.
        const MAX_PARTITIONS: usize = 16;
        if table.rows.len() > MAX_PARTITIONS
            && let Some(&(expression, _)) = table.guards.first()
        {
            report.proofs.push(Proof {
                owner,
                expression,
                status: ProofStatus::Unknown,
            });
            continue;
        }
        for row in &table.rows {
            for &(g, residual) in row {
                if residual && let Some(&(expression, _)) = table.guards.get(g) {
                    report.proofs.push(Proof {
                        owner,
                        expression,
                        status: ProofStatus::Unknown,
                    });
                }
            }
            let mut parts = BTreeMap::new();
            let mut uncertain_parts = std::collections::BTreeSet::new();
            for style in styles {
                let live = style
                    .guard()
                    .map(|g| row.iter().find(|entry| entry.0 == g).map(|entry| entry.1));
                if live == Some(None) {
                    continue;
                }
                let (fg, bg) = parts.entry(style.part()).or_insert((None, None));
                if style.name() == "__contrast_unknown" {
                    uncertain_parts.insert(style.part());
                    *fg = None;
                    *bg = None;
                    continue;
                }
                let value = if live == Some(Some(true))
                    || style.guard().is_some_and(|mut g| {
                        while let Some(p) = table.guards.get(g).and_then(|guard| guard.1) {
                            if row
                                .iter()
                                .find(|entry| entry.0 == p)
                                .map(|entry| entry.1)
                                .unwrap_or(false)
                            {
                                return true;
                            }
                            g = p;
                        }
                        false
                    }) {
                    None
                } else {
                    style.value()
                };
                match style.name() {
                    "color" => *fg = Some((style.expression(), value)),
                    "bg" => *bg = Some((style.expression(), value)),
                    _ => {}
                }
            }
            for (part, (fg, bg)) in parts {
                if let Some((expression, _)) = fg.or(bg).or_else(|| {
                    styles
                        .iter()
                        .find(|style| style.name() == "__contrast_unknown" && style.part() == part)
                        .map(|style| (style.expression(), None))
                }) {
                    report.proofs.push(Proof {
                        owner,
                        expression,
                        status: if uncertain_parts.contains(&part) {
                            ProofStatus::Unknown
                        } else {
                            contrast(fg.and_then(|v| v.1), bg.and_then(|v| v.1))
                        },
                    });
                }
            }
        }
    }
    // Keep the source-checker order for facts attached to the same node.
    report.diagnostics.sort_by_key(|d| {
        let location = if matches!(
            d.code.as_str(),
            "exit_snapshot_long_duration" | "nested_scroll_missing_overscroll"
        ) {
            d.span.map(|(_, end)| (end, end))
        } else {
            d.span
        };
        let location = order
            .get(&(d.path.clone(), d.code.clone(), d.span))
            .copied()
            .or(location);
        (
            d.path.clone(),
            matches!(
                d.code.as_str(),
                "desynced_bg_color_transition" | "rtl_mirrored_rotated_icon"
            ),
            location,
            !matches!(
                d.code.as_str(),
                "unprojected_control_pseudo" | "border_color_without_border_width"
            ),
        )
    });
    report.diagnostics.dedup();
    report
}
