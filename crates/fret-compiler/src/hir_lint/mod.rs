//! Post-specialization checks. Unresolved visual facts are separate from configurable warnings.
use crate::{
    CompilerDiagnostic as Diagnostic, PackageRole, ResolvedLintConfig,
    hir::*,
    query::{Inputs, PackageId},
    sema::{self, ConstValue as V, HirResolver, lut::ThemeSkinLut},
};
use std::collections::BTreeMap;
mod controls;
mod craft;
mod layout;
mod rtl;
mod security;
mod states;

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
    wrapped_controller: Option<crate::typecheck::nodes::RootController>,
    report: &'a mut LintReport,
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
    fn property(&mut self, id: Handle<HirAttr>, name: &str, expr: ExprId) {
        let b = self.b;
        self.craft_property(name, expr);
        if matches!(
            b.exprs().get(expr),
            Some(HirExpr::Call { .. } | HirExpr::Record(_) | HirExpr::Ternary { .. })
        ) && raw_color(b, expr)
        {
            self.lint(
                id,
                "no_raw_color",
                "use a color token for component and skin paint",
            );
        }
        if matches!(
            name,
            "labelled_by"
                | "described_by"
                | "aria_labelled_by"
                | "aria_described_by"
                | "aria_labelledby"
                | "aria_describedby"
                | "aria_errormessage"
        ) && (matches!(
            b.exprs().get(expr),
            Some(HirExpr::Literal(Literal::Str(_) | Literal::RawStr(_)) | HirExpr::FmtString(_))
        ) || self
            .inputs
            .typed
            .get(&self.owner)
            .and_then(|t| t.expr_type_labels.get(expr.index()))
            .and_then(Option::as_deref)
            == Some("String"))
        {
            self.lint(
                expr,
                "invalid_a11y_relation_ref",
                "accessibility relations require a scoped &handle reference",
            );
        }
        match b.exprs().get(sema::unwrap_group(b, expr)) {
            Some(HirExpr::Literal(Literal::Color(s)))
                if b.text(*s)
                    .and_then(sema::parse_color_literal)
                    .is_some_and(|c| c.get(3).is_some_and(|alpha| *alpha != 0)) =>
            {
                self.lint(
                    id,
                    "no_raw_color",
                    "use a color token for component and skin paint",
                )
            }
            Some(HirExpr::Literal(Literal::Length(s)))
                if !is_identity(b.text(*s).unwrap_or_default()) =>
            {
                if name == "font_size" {
                    self.lint(
                        id,
                        "no_raw_font_size",
                        "use a typography token for font_size",
                    );
                }
                if name == "radius" || name.starts_with("radius_") {
                    self.lint(
                        id,
                        "no_raw_radius",
                        "use a radius token or zero for corner geometry",
                    );
                }
            }
            _ => {}
        }
        if self.rtl && rtl::physical_edge(b, name, expr) {
            self.lint(
                id,
                "physical_edge_in_rtl_project",
                "use a logical start or end edge for this RTL layout",
            );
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
        let mut props = BTreeMap::new();
        let mut property_occurrences = Vec::new();
        let mut rule_property_occurrences = Vec::new();
        let mut click = false;
        let mut pointer = false;
        let mut children = 0;
        let mut has_slot = false;
        let mut spread = false;
        let mut content = None;
        let mut routed = false;
        let mut predicates = Vec::new();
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
                    HirStmt::Node(_) => children += 1,
                    HirStmt::Slot(_) => has_slot = true,
                    HirStmt::Attr(a) => {
                        spread |= matches!(b.attrs().get(a), Some(HirAttr::Spread(_)));
                        if let Some(&HirAttr::Property(k, e)) = b.attrs().get(a) {
                            let name = k.and_then(|k| b.text(k)).unwrap_or(&tag);
                            if matches!(name, "text" | "content" | "value") {
                                content = Some(e);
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
                            routed |= a.args.get(b.args()).unwrap_or_default().iter().any(|arg|matches!(*arg,HirArg::Value(e) if matches!(sema::dot_member_name(b,e),Some("hover"|"focus_visible"|"pressed"))));
                        }
                    }
                    HirStmt::Rule(r) => {
                        if let Some(rule) = b.rules().get(r) {
                            predicates.push(rule.condition);
                            let mut rules = vec![rule.effects];
                            while let Some(effects) = rules.pop() {
                                for stmt in b.block(effects).unwrap_or_default() {
                                    match *stmt {
                                        HirStmt::Rule(nested) => {
                                            if let Some(nested) = b.rules().get(nested) {
                                                rules.push(nested.effects);
                                            }
                                        }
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
                    }
                    HirStmt::Control(Control::On(_), block) => {
                        for s in b.block(block).unwrap_or_default() {
                            if let HirStmt::Label(n) = *s {
                                click |= b.text(n) == Some("click");
                                pointer |= matches!(
                                    b.text(n),
                                    Some(
                                        "press"
                                            | "activate"
                                            | "click"
                                            | "tap"
                                            | "pointer_down"
                                            | "pointer_up"
                                    )
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.rtl = package_rtl
            && !props
                .get("direction")
                .is_some_and(|(_, expr)| sema::dot_member_name(b, *expr) == Some("ltr"));
        if matches!(tag.as_str(), "row" | "frame" | "col" | "stack")
            && let Some((_, e)) = props.get("skin")
            && let Some(name) = sema::body_path_string(b, *e)
            && let Some(sym) = resolver.universe.resolve(self.owner.file, &name)
            && let Some((_, _, skin)) = resolver.universe.body(sym.owner)
            && !self.wrapped
            && b.parts().is_empty()
            && !routed
        {
            for rule in skin.rules().values() {
                if let Some(state @ ("checked" | "indeterminate" | "expanded" | "selected")) =
                    sema::dot_member_name(skin, rule.condition)
                {
                    self.lint(id,"unprojected_control_pseudo",&format!("`when .{state}` needs a pseudo-state unavailable here. Style the projecting part or use @visual_from"));
                }
            }
        }
        let controller = callee.map_or(Some(tag.as_str()), |c| {
            c.wraps.as_ref().map(|w| w.path.as_str())
        });
        self.host = sema::checked_span(self.snapshot, self.owner, id);
        self.state_rules(node.children, tag == "icon");
        self.node_contract(id, &tag, node, &props, resolver);
        let mut context = self.layout(id, &tag, &props, parent, spread);
        self.rtl = package_rtl && !context.ltr;
        // A forwarded root without its own `wraps` can acquire its controller
        // from its caller. Closed native surfaces check properties against
        // their resolved element and root controller schema.
        let is_root = sema::component::component_body_block(b)
            .and_then(|block| b.block(block))
            .is_some_and(|s| s.contains(&HirStmt::Node(id)));
        let has_part = b
            .block(node.children)
            .unwrap_or_default()
            .iter()
            .any(|s| matches!(s, HirStmt::Part(_)));
        let node_wrapped = if is_root {
            self.wrapped_controller
        } else if matches!(
            self.wrapped_controller,
            Some(crate::typecheck::nodes::RootController::Host(_))
        ) && has_part
        {
            Some(crate::typecheck::nodes::RootController::Host(None))
        } else {
            None
        };
        let native = callee.is_none() && (!spread || self.wrapped_controller.is_some());
        if native {
            for (attribute, name) in rule_property_occurrences {
                if crate::typecheck::nodes::native_property_allowed_for(&tag, node_wrapped, name)
                    == Some(false)
                {
                    self.report.diagnostics.push(Diagnostic::error(
                        "E205",
                        self.path,
                        sema::checked_span(self.snapshot, self.owner, attribute),
                        format!("unknown built-in property `{name}`"),
                    ));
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
                    && crate::typecheck::nodes::native_property_allowed_for(
                        &tag,
                        node_wrapped,
                        name,
                    ) == Some(false)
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
        self.control(id, &tag, &props, &mut context);
        if context.disabled_ink.is_some()
            && matches!(tag.as_str(), "text" | "icon")
            && props.get("color").is_some_and(|(_, e)| {
                !matches!(b.exprs().get(*e), Some(HirExpr::Literal(Literal::Null)))
            })
            && !predicates
                .iter()
                .any(|&e| sema::dot_member_name(b, e) == Some("disabled"))
            && !props.contains_key("skin")
        {
            self.lint(id,"dead_disabled_child_color","inherit the disabled color from the control or give this leaf its own disabled color");
        }
        self.craft_node(
            id,
            &tag,
            controller,
            &props,
            pointer,
            (children, has_slot, spread, parent.interactive),
        );
        let interactive = click
            || crate::typecheck::nodes::Controller::for_node_tag(&tag).is_some()
            || callee.is_some_and(|c| c.wraps.is_some());
        if routed && interactive {
            self.lint(id,"visual_from_shadows_interactive_pseudo","project the state onto a non-interactive container so this control retains its own hover, press and focus feedback");
        }
        if !routed {
            let hit = props
                .get("hit")
                .and_then(|&(_, e)| sema::dot_member_name(b, e));
            for &e in &predicates {
                if let Some(state @ ("hover" | "pressed")) = sema::dot_member_name(b, e) {
                    if matches!(hit, Some("none" | "passthrough")) {
                        self.lint(id,"unprojected_control_pseudo",&format!("`when .{state}` needs a pseudo-state unavailable here. Style the projecting part or use @visual_from"));
                    } else if parent.blocked && !(state == "pressed" && interactive) {
                        self.lint(id,"dead_hit_none_pseudo",&format!("`when .{state}` cannot receive pointer feedback under hit: .none. Move it to a hit target or use @visual_from"));
                    }
                }
            }
        }
        if let Some(&(a, _)) = props.get("border_color")
            && !props.contains_key("skin")
            && !props.contains_key("border")
            && !props
                .keys()
                .any(|name| name.starts_with("border_") && name.ends_with("_width"))
            && callee.is_none()
            && predicates.is_empty()
        {
            self.lint(a,"border_color_without_border_width","this border color has no visible width. Reserve a non-zero border width at rest or remove the color");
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
            }) || dot("truncate") == Some("ellipsis");
            let multiline=props.get("max_lines").and_then(|&(_,e)|resolver.eval_const_expr(self.owner,b,e,&BTreeMap::new(),None)?.as_f64()).map_or_else(||{
                !truncated && (content.is_some_and(|e|matches!(b.exprs().get(e),Some(HirExpr::Literal(Literal::Str(k)|Literal::RawStr(k))) if b.text(*k).and_then(sema::decode_literal_string).is_some_and(|s|s.contains(['\r','\n'])))) || dot("overflow").or_else(||dot("overflow_y"))==Some("clip") && dot("overflow_wrap")==Some("anywhere"))
            },|n|n>1.);
            if !multiline && dot("self_align_y") == Some("stretch") {
                self.lint(
                    id,
                    "stretched_text_leaf",
                    "use self_align_y: .center or center the intrinsic text in a parent container",
                );
            }
            if !multiline
                && (definite("h")
                    || definite("size")
                    || dot("h").or_else(|| dot("size")) == Some("fill"))
            {
                self.lint(
                    id,
                    "fixed_height_text_leaf",
                    "size a parent container and center the intrinsic text leaf within it",
                );
            }
        }
        if tag.rsplit("::").next() == Some("IconButton")
            && props.contains_key("w") != props.contains_key("h")
        {
            self.lint(
                id,
                "non_square_icon_button",
                "set both w and h on an icon button or inherit both dimensions",
            );
        }
        if click
            && matches!(tag.as_str(), "row" | "col" | "frame")
            && b.parts().is_empty()
            && !self.wrapped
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
        if let Some(&(_, expression)) = props
            .get("color")
            .or_else(|| props.get("bg"))
            .or_else(|| props.get("gradient"))
        {
            let status = if uncertain_contrast {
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
        context
    }
    fn run(&mut self, resolver: &mut HirResolver<'_>) {
        self.security(resolver);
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
        self.structure();
        let b = self.b;
        for (id, p) in b.params().iter() {
            self.semantic_choice(id, p, resolver);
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
        if self.owner.local.kind == ItemKind::Skin {
            self.state_rules(b.root().fields, false);
            for (id, attr) in b.attrs().iter() {
                if let HirAttr::Property(Some(name), expr) = *attr {
                    self.property(id, b.text(name).unwrap_or_default(), expr);
                }
            }
        }
        let mut stack = vec![(b.root().fields, layout::Context::default())];
        while let Some((block, parent)) = stack.pop() {
            for &stmt in b.block(block).unwrap_or_default().iter().rev() {
                match stmt {
                    HirStmt::Node(id) => {
                        if let Some(node) = b.nodes().get(id) {
                            let child = self.node(id, node, resolver, parent);
                            stack.push((node.children, child));
                        }
                    }
                    HirStmt::Control(Control::For, body) => {
                        self.list_loop(body, parent, resolver);
                        let mut child = parent;
                        child.repeated = true;
                        stack.push((body, child));
                    }
                    HirStmt::Control(_, block) | HirStmt::ValueArm(block) => {
                        stack.push((block, parent))
                    }
                    HirStmt::Slot(id) => {
                        if let Some(s) = b.slots().get(id) {
                            stack.push((s.contract, parent));
                        }
                    }
                    _ => {}
                }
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

pub(crate) fn check(root: PackageId, i: &Inputs, lut: &ThemeSkinLut) -> LintReport {
    let mut report = LintReport::default();
    let mut order = VisualOrder::new();
    let u = i.universe();
    let mut resolver = HirResolver::new(&u);
    let Some(spec) = i.specs.get(&root) else {
        return report;
    };
    let levels = spec
        .manifest
        .as_ref()
        .map(|m| m.lints.clone())
        .unwrap_or_default();
    let rtl = spec
        .manifest
        .as_deref()
        .is_some_and(crate::lint_facts::rtl_package);
    if let Some(library) = i.libraries.get(&root) {
        report.diagnostics.extend_from_slice(&library.diagnostics);
    }
    for (&file, spec_path) in &spec.files {
        let path = i.paths.get(&file).map(String::as_str).unwrap_or(spec_path);
        let Some(snapshot) = i.snapshots.get(&file) else {
            continue;
        };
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
            let wrapped_controller = b.stmts().iter().find_map(|s| match *s {
                HirStmt::Wraps(e, _) => {
                    let path = sema::body_path_string(b, e)?;
                    Some(crate::typecheck::nodes::Controller::for_tag(&path).map_or(
                        crate::typecheck::nodes::RootController::Host(None),
                        crate::typecheck::nodes::RootController::Native,
                    ))
                }
                _ => None,
            });
            Walk {
                order: &mut order,
                host: sema::owner_span(snapshot, owner),
                inputs: i,
                owner,
                b,
                snapshot,
                path,
                levels: &levels,
                rtl,
                wrapped: wrapped_controller.is_some(),
                wrapped_controller,
                report: &mut report,
                themed_tokens: lut.tokens.keys().any(|(theme, _)| theme.is_some()),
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
                let live = style.guard().map(|g| {
                    row.binary_search_by_key(&g, |&(n, _)| n)
                        .ok()
                        .and_then(|idx| row.get(idx).map(|entry| entry.1))
                });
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
                                .binary_search_by_key(&p, |&(n, _)| n)
                                .ok()
                                .and_then(|idx| row.get(idx).map(|entry| entry.1))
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

fn raw_color(b: &BodyHir, root: ExprId) -> bool {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        match b.exprs().get(id) {
            Some(HirExpr::Literal(Literal::Color(k)))
                if b.text(*k)
                    .and_then(sema::parse_color_literal)
                    .is_some_and(|c| c.get(3).is_some_and(|alpha| *alpha != 0)) =>
            {
                return true;
            }
            Some(
                HirExpr::Call { args, .. }
                | HirExpr::Record(args)
                | HirExpr::Tuple(args)
                | HirExpr::List(args),
            ) => stack.extend(args.get(b.args()).unwrap_or_default().iter().filter_map(
                |a| match *a {
                    HirArg::Named(_, e) | HirArg::Value(e) => Some(e),
                    _ => None,
                },
            )),
            Some(HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            }) => stack.extend([*then_expr, *else_expr]),
            _ => {}
        }
    }
    false
}
