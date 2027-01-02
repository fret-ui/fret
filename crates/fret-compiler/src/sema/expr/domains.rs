//! Closed property domains and bounded structural values.
use super::*;
use crate::hir::{BinaryOp, UnaryOp};
use crate::model::nodes::{
    self, Controller, NativeProperty as Native, PropertyAuthoringContext as Context,
};
use fret_loader::schema::{BuiltinProp, PropertyDomain as D};

impl PropertyTarget {
    /// Rest props carry identity and input policy. A delegated native root can
    /// additionally receive its own descriptor options, never implicit state.
    pub(super) fn accepts_non_visual(&self, key: &str, controller: Option<&str>) -> bool {
        match key {
            "item_key" | "disabled" | "readonly" | "read_only" | "drag_effect" => true,
            _ => controller
                .into_iter()
                .chain([self.tag.as_str(), self.element.as_str()])
                .filter_map(Controller::for_tag)
                .any(|c| c.is_configuration(key)),
        }
    }
}

pub(in crate::sema) fn number(b: &BodyHir, e: ExprId) -> Option<(f64, &str)> {
    let mut id = unwrap_group(b, e);
    let mut negative = false;
    while let HirExpr::Unary {
        op: UnaryOp::Negate,
        expr,
    } = *b.exprs().get(id)?
    {
        negative = !negative;
        id = unwrap_group(b, expr);
    }
    let HirExpr::Literal(Literal::Length(n) | Literal::Int(n) | Literal::Float(n)) =
        *b.exprs().get(id)?
    else {
        return None;
    };
    let (v, u) = split_numeric(b.text(n)?)?;
    let v = v.replace('_', "").parse::<f64>().ok()?;
    Some((if negative { -v } else { v }, u))
}
impl ExprChecker<'_> {
    // A theme token can change after compilation and is not a static bound.
    pub(super) fn clamp_constant(
        &mut self,
        e: ExprId,
        env: &LocalEnv,
    ) -> Option<(f64, Option<u32>)> {
        use crate::sema::types::ConstValue;
        match self.immutable_constant(e, env)? {
            ConstValue::Length {
                unit_tag,
                value_bits,
            } => Some((f64::from(f32::from_bits(value_bits)), Some(unit_tag))),
            value => value.as_f64().map(|n| (n, None)),
        }
    }

    // Evaluate only immutable dependencies, in declaration order.
    pub(super) fn immutable_constant(
        &self,
        e: ExprId,
        env: &LocalEnv,
    ) -> Option<crate::sema::types::ConstValue> {
        let b = self.body;
        let mut dependencies = BTreeMap::new();
        if provenance::any(b, e, env, |_, expr| {
            match expr {
                HirExpr::TokenRef(..) => return true,
                HirExpr::Ident(id) if let Some(name) = b.text(id) => {
                    if let Some(&init) = env.immutable.get(name) {
                        dependencies.insert(init, name);
                    } else if env.locals.contains_key(name) {
                        return true;
                    }
                }
                _ => {}
            }
            false
        }) {
            return None;
        }
        let mut evaluator = self.resolver.without_token_defaults();
        let mut locals = BTreeMap::new();
        for (init, name) in dependencies {
            let value = evaluator.eval_const_expr(self.owner, b, init, &locals, None)?;
            locals.insert(name.to_owned(), value);
        }
        evaluator.eval_const_expr(self.owner, b, e, &locals, None)
    }
}
pub(super) fn integer(b: &BodyHir, e: ExprId, env: &LocalEnv) -> Option<i64> {
    crate::hir::worklist::fold_ops(
        b,
        e,
        |expr| match expr {
            HirExpr::Literal(Literal::Int(n)) => b.text(n)?.replace('_', "").parse().ok(),
            HirExpr::Ident(n) => env.int_constants.get(b.text(n)?).copied(),
            _ => None,
        },
        |op, value| match op {
            UnaryOp::Negate => value.checked_neg(),
            _ => None,
        },
        |_, left| left.is_none(),
        |op, x, y| match op {
            BinaryOp::Add => x?.checked_add(y?),
            BinaryOp::Subtract => x?.checked_sub(y?),
            BinaryOp::Multiply => x?.checked_mul(y?),
            BinaryOp::Divide => x?.checked_div(y?),
            _ => None,
        },
    )
}

pub(crate) fn branches(b: &BodyHir, e: ExprId) -> Vec<ExprId> {
    let mut out = Vec::new();
    let mut stack = vec![e];
    while let Some(id) = stack.pop() {
        let id = unwrap_group(b, id);
        match b.exprs().get(id) {
            Some(HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            }) => stack.extend([*then_expr, *else_expr]),
            Some(HirExpr::Match { arms, .. }) => {
                for a in b.block(*arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(sc) = *a
                        && let Some(HirStmt::Expr(e)) = b.block(sc).and_then(|s| s.last())
                    {
                        stack.push(*e);
                    }
                }
            }
            _ => out.push(id),
        }
    }
    out
}
// Only follow result-producing edges. Conditions and unrelated record fields
// do not contribute to the set of possible keywords or record shapes.
pub(super) fn leaves(b: &BodyHir, e: ExprId, env: &LocalEnv) -> Vec<ExprId> {
    let mut pending = vec![e];
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        for leaf in branches(b, id) {
            match b.exprs().get(leaf) {
                Some(HirExpr::Ident(k))
                    if let Some(&init) = b.text(*k).and_then(|n| env.immutable.get(n)) =>
                {
                    pending.push(init)
                }
                Some(HirExpr::Binary {
                    op: BinaryOp::Coalesce,
                    lhs,
                    rhs,
                }) => pending.extend([*lhs, *rhs]),
                _ => out.push(leaf),
            }
        }
    }
    out
}
impl ExprChecker<'_> {
    fn keyword_value(&self, e: ExprId, env: &LocalEnv, choices: &[&str]) -> bool {
        let b = self.body;
        let projections = self.projected_values(e, env);
        leaves(b, e, env)
            .iter()
            .all(|&leaf| match b.exprs().get(leaf) {
                Some(HirExpr::Literal(Literal::Null)) => true,
                Some(HirExpr::DotMember {
                    name,
                    has_argument_list: false,
                    ..
                }) => b.text(*name).is_some_and(|n| choices.contains(&n)),
                Some(HirExpr::Ident(_)) if !projections.is_empty() => projections
                    .iter()
                    .all(|&x| dot_member_name(b, x).is_some_and(|n| choices.contains(&n))),
                _ => false,
            })
    }
    fn record_field_valid(&self, prop: BuiltinProp, key: &str, ty: TypeId) -> bool {
        let t = &self.resolver.types;
        if let Some(slots) = prop.tuple_field(key) {
            return matches!(t.get(ty), TypeKind::Tuple(items) if items.len() == slots.len()
                && items.iter().zip(slots).all(|(&item,&abi)| self.field_type_valid(item, abi)));
        }
        prop.field_type(key)
            .is_some_and(|abi| self.field_type_valid(ty, abi))
    }

    fn field_type_valid(&self, ty: TypeId, abi: u16) -> bool {
        use PrimitiveType as P;
        let t = &self.resolver.types;
        if t.is_indeterminate(ty) {
            return true;
        }
        if t.is_option(ty) {
            if abi & fret_loader::NULLABLE_TYPE_BIT == 0 {
                return false;
            }
            if t.is_null(ty) {
                return true;
            }
        }
        let actual = t.as_primitive(t.strip_option(ty));
        match abi & !fret_loader::NULLABLE_TYPE_BIT {
            fret_loader::TY_LENGTH_ID => matches!(actual, Some(P::Length | P::NonPercentLength)),
            fret_loader::TY_COLOR_ID => actual == Some(P::Color),
            fret_loader::TY_U64_ID => actual == Some(P::U64),
            fret_loader::TY_BOOL_ID => actual == Some(P::Bool),
            fret_loader::TY_ANGLE_ID => actual == Some(P::Angle),
            fret_loader::TY_NUMBER_ID => actual.is_some_and(P::is_ordinary_numeric),
            fret_loader::TY_RATIO_ID => actual == Some(P::Ratio),
            _ => false,
        }
    }

    fn record_sources(&mut self, prop: BuiltinProp, e: ExprId, env: &LocalEnv) {
        let b = self.body;
        let mut pending = vec![(e, false)];
        let mut seen = BTreeSet::new();
        while let Some((site, expanded)) = pending.pop() {
            let sources = leaves(b, site, env);
            if !expanded {
                if !seen.insert(site) {
                    continue;
                }
                pending.push((site, true));
                for &record in &sources {
                    if let Some(HirExpr::Record(args)) = b.exprs().get(record) {
                        pending.extend(args.get(b.args()).unwrap_or_default().iter().filter_map(
                            |arg| match *arg {
                                HirArg::Spread(value) => Some((value, false)),
                                _ => None,
                            },
                        ));
                    }
                }
                continue;
            }
            // A sorted record cannot encode a different winning spelling per
            // branch. Retain the constructor so the consumer can request the
            // canonical layout before the branch values are joined.
            if prop.domain() == D::Insets {
                let mut origin = unwrap_group(b, site);
                for _ in 0..env.immutable.len() {
                    let Some(HirExpr::Ident(k)) = b.exprs().get(origin) else {
                        break;
                    };
                    let Some(&init) = b.text(*k).and_then(|n| env.immutable.get(n)) else {
                        break;
                    };
                    origin = unwrap_group(b, init);
                }
                if matches!(
                    b.exprs().get(origin),
                    Some(HirExpr::Ternary { .. } | HirExpr::Match { .. })
                ) {
                    self.inset_sources.insert(site, origin);
                }
            }
            for &record in &sources {
                let Some(HirExpr::Record(args)) = b.exprs().get(record) else {
                    continue;
                };
                // Anonymous records are sorted by field name for storage. Keep the
                // winning spelling for each edge across that loss of source order.
                let mut known = prop.domain() == D::Insets && sources.len() == 1;
                let mut fields = [None; 4];
                let mut segment = crate::sema::InsetSegment::default();
                for arg in args.get(b.args()).unwrap_or_default() {
                    if let HirArg::Spread(x) = *arg {
                        segment = Default::default();
                        if let Some(spread) = self.inset_fields.get(&x) {
                            for (slot, &name) in fields.iter_mut().zip(spread) {
                                if name.is_some() {
                                    *slot = name;
                                }
                            }
                        } else {
                            known = false;
                        }
                        continue;
                    }
                    let HirArg::Named(k, x) = *arg else { continue };
                    let Some(name) = b.text(k) else { continue };
                    if prop == BuiltinProp::Transform
                        && name == "perspective"
                        && !self.non_percent_length(x, env)
                    {
                        self.push_error(
                            self.expr_span(x),
                            "E205",
                            "perspective expects a non-percent Length",
                        );
                    }
                    let valid = if prop.domain() == D::Insets {
                        segment
                            .write(name, |slot| {
                                fields[slot] = Some(k);
                                Some(())
                            })
                            .is_some()
                    } else if prop.tuple_field(name).is_some() {
                        true
                    } else {
                        prop.field_type(name).is_some()
                            && prop
                                .field_keywords(name)
                                .is_none_or(|choices| self.keyword_value(x, env, choices))
                    };
                    if !valid {
                        self.push_error(
                            self.expr_span(x),
                            "E205",
                            format!(
                                "unknown record field `{}` or ambiguous {} field",
                                name,
                                prop.as_str()
                            ),
                        );
                    }
                }
                if known {
                    self.inset_fields.insert(site, fields);
                } else if prop.domain() == D::Insets && sources.len() == 1 {
                    self.inset_sources.insert(site, record);
                }
            }
        }
    }

    pub(super) fn check_fill_fields(
        &mut self,
        name: &str,
        fields: &[(String, TypeId)],
        stmts: &[HirStmt],
    ) {
        let mut seen = BTreeSet::new();
        let mut binds = Vec::new();
        let mut bad = false;
        let mut full_arity = false;
        for s in stmts {
            if let HirStmt::Control(Control::Bind(false), sc) = *s {
                let mut key = None;
                let mut binder = "_";
                for t in self.body.block(sc).unwrap_or_default() {
                    match *t {
                        HirStmt::Label(n) => key = self.body.text(n),
                        HirStmt::Binder(n) => binder = self.body.text(n).unwrap_or("_"),
                        _ => {}
                    }
                }
                if let Some(k) = key {
                    // DuplicateField already diagnoses this fill. A signature hint
                    // would repeat the invalid named binders.
                    if !seen.insert(k) {
                        return;
                    }
                    bad |= !fields.iter().any(|(n, _)| n == k);
                } else {
                    full_arity = true;
                }
                binds.push((key, binder));
            }
        }
        if bad || (full_arity && binds.len() != fields.len()) {
            let signature = fields
                .iter()
                .map(|(name, ty)| {
                    let mut label = self.resolver.types.label(*ty);
                    if let TypeKind::Nominal(def) = self.resolver.types.get(*ty)
                        && let Some(origin) = def.origin
                        && !label.contains("::")
                        && let Some(root) = self
                            .universe
                            .path(origin.owner.file)
                            .split('/')
                            .next()
                            .filter(|p| !p.contains('.') && !p.is_empty())
                    {
                        label = format!("{root}::{label}");
                    }
                    format!("{name}: {label}")
                })
                .collect::<Vec<_>>()
                .join(", ");
            let available = fields.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>();
            let remaining = available
                .iter()
                .copied()
                .filter(|k| !seen.contains(k))
                .collect::<Vec<_>>();
            let hints = binds
                .iter()
                .map(|(key, binder)| {
                    let k = key
                        .filter(|k| available.contains(k))
                        .or_else(|| remaining.contains(binder).then_some(*binder))
                        .or({
                            if let [one] = remaining.as_slice() {
                                Some(*one)
                            } else {
                                None
                            }
                        })?;
                    Some(format!("{k}: {binder}"))
                })
                .collect::<Option<Vec<_>>>();
            let mut msg = format!(
                "expected slot {name}({signature}). Available fields: {}",
                available.join(", ")
            );
            if let Some(h) = hints {
                msg.push_str(&format!(". Try named binders: ({})", h.join(", ")));
            }
            self.resolver.error_owner(self.owner, "E410", msg);
        }
    }
    fn record_hint(&mut self, prop: BuiltinProp, e: ExprId) -> Option<TypeId> {
        let layout = prop.source_fields()?;
        let b = self.body;
        let mut names = BTreeSet::new();
        let mut record = false;
        for value in branches(b, e) {
            if let Some(HirExpr::Record(args)) = b.exprs().get(value) {
                record = true;
                for arg in args.get(b.args()).unwrap_or_default() {
                    if let HirArg::Named(k, _) = *arg
                        && let Some(name) = b.text(k)
                    {
                        names.insert(name);
                    }
                }
            }
        }
        if !record {
            return None;
        }
        names.extend(layout.iter().map(|(name, _)| *name));
        let fields = names
            .into_iter()
            .filter_map(|name| {
                let ty = if let Some(slots) = prop.tuple_field(name) {
                    let items = slots.iter().map(|&id| self.type_from_abi_id(id)).collect();
                    self.resolver.types.tuple(items)
                } else {
                    self.type_from_abi_id(prop.field_type(name)?)
                };
                Some((name.into(), ty))
            })
            .collect();
        Some(self.resolver.types.record(fields))
    }

    pub(super) fn check_domain(
        &mut self,
        target: Option<&PropertyTarget>,
        attribute: Handle<HirAttr>,
        key: &str,
        e: ExprId,
        env: &LocalEnv,
        conditional: bool,
    ) -> TypeId {
        let before = self.resolver.diagnostics.len();
        let b = self.body;
        let span = self.expr_span(e);
        let tag = target.map(|t| t.tag.as_str());
        let element = target.map(|t| t.element.as_str());
        let context = if tag.is_none() {
            Context::Skin
        } else if conditional {
            Context::ConditionalNode
        } else {
            Context::Node
        };
        let ctrl = tag.and_then(Controller::for_tag);
        if key == "padding" {
            self.resolver.error_at(
                self.owner,
                attribute,
                "E205",
                "use pad instead of padding on built-in nodes and styles",
            );
        }
        if matches!(key, "dir" | "axis")
            && leaves(b, e, env)
                .into_iter()
                .any(|leaf| dot_member_name(b, unwrap_group(b, leaf)) == Some("column"))
        {
            self.resolver
                .error_at(self.owner, attribute, "E205", "use .col instead of .column");
        }
        if key == "hud_scale"
            && (env.restrict_hud_scale
                || matches!(b.root().kind, ItemKind::Skin | ItemKind::ModOverride))
        {
            self.resolver.error_at(self.owner, attribute, "E205",
                "`hud_scale` requires a node declaration or a data-only when guard. Skins, part overrides, pseudo states and container queries cannot set it");
        }
        if key == "secret" && ctrl == Some(Controller::TextEdit) {
            if conditional {
                self.resolver.error_at(
                    self.owner,
                    attribute,
                    "E205",
                    "text editor `secret` must be a static constant `Bool` on the node, not conditional",
                );
            } else if target.is_some_and(|t| t.forwarded) {
                self.resolver.error_at(
                    self.owner,
                    attribute,
                    "E205",
                    "text editor `secret` must be declared directly on the text editor node as a static constant `Bool`",
                );
            } else if !matches!(
                self.resolver
                    .eval_const_expr(self.owner, b, e, &BTreeMap::new(), None),
                Some(crate::sema::ConstValue::Bool(_))
            ) {
                self.resolver.error_at(
                    self.owner,
                    attribute,
                    "E205",
                    "`secret` on text editors requires a compile-time constant `Bool`",
                );
            }
        }
        let native = ctrl.and_then(|c| c.property(key)).or_else(|| {
            let prop = BuiltinProp::from_name(key)?;
            (matches!(prop, BuiltinProp::Min | BuiltinProp::Max) && prop.accepts_host(tag?))
                .then_some(Native::Scalar)
        });
        // The lint walk owns native node name errors, including CSS migration
        // hints. Only skins and forwarded surfaces need a separate name check.
        let unknown = match target {
            None => !nodes::NodeProperties::STYLES.accepts(key),
            Some(t) if t.forwarded => {
                nodes::native_property_allowed(&t.tag, key) == Some(false)
                    && nodes::native_property_allowed(&t.element, key) != Some(true)
            }
            Some(_) => false,
        };
        if unknown && !key.is_empty() && !matches!(key, "value" | "default_value" | "aria_selected")
        {
            let mut diagnostic = CompilerDiagnostic::error(
                if b.root().kind == ItemKind::ModOverride {
                    "E412"
                } else {
                    "E205"
                },
                self.universe.path(self.owner.file),
                checked_span(self.snapshot, self.owner, attribute),
                format!("unknown built-in property `{key}`"),
            );
            if let Some(hint) = fret_loader::schema::AuthoringSchema::css_migration_hint(key) {
                diagnostic = diagnostic.with_suggestion(hint);
            }
            self.resolver.diagnostics.push(diagnostic);
        }
        if key != "material"
            && !BuiltinProp::from_name(key).is_some_and(BuiltinProp::allows_scroll_progress)
            && (key == "visible"
                || key == "text"
                || crate::sema::property_caps_hir(b, key, Some(e))
                    & (fret_loader::schema::CAP_LAYOUT | fret_loader::schema::CAP_TYPOGRAPHY)
                    != 0)
        {
            self.reject_scroll(e, env);
        }
        if key == "display" && self.invalid_display(e, env) {
            self.push_error(span, "E205", "display expects .auto, .none or .contents");
        }
        for leaf in branches(b, e) {
            if let Some(HirExpr::DotMember {
                name,
                has_argument_list,
                ..
            }) = b.exprs().get(leaf)
            {
                let dot = b.text(*name).unwrap_or_default();
                let direct = leaf == unwrap_group(b, e) && !*has_argument_list;
                if (nodes::radius(key) && !matches!(dot, "parent_radius" | "concentric"))
                    || (matches!(dot, "parent_radius" | "concentric")
                        && (key != "radius" || !direct))
                    || (dot == "inherit"
                        && (!direct
                            || !matches!(
                                key,
                                "color" | "fill" | "direction" | "typography_boundary"
                            )))
                    || (dot == "transparent"
                        && (*has_argument_list
                            || !(matches!(key, "bg" | "color" | "tint" | "fill")
                                || key.ends_with("_color"))))
                {
                    self.push_error(
                        self.expr_span(leaf),
                        "E205",
                        format!(".{dot} is not valid for {key}"),
                    );
                }
            }
        }
        let property = BuiltinProp::from_name(key)
            .filter(|p| {
                p.is_common()
                    || element.is_none_or(|tag| nodes::native_property_allowed(tag, key).is_some())
            })
            .map(|p| p.for_host(element.unwrap_or_default()));
        if env.changes_queried_box(b, property) {
            self.expr_error(
                e,
                "E304",
                "a container query cannot change its own outer box",
            );
        }
        let numeric = number(b, e);
        let boolean = matches!(
            b.exprs().get(unwrap_group(b, e)),
            Some(HirExpr::Literal(Literal::Bool(_)))
        );
        let invalid = match key {
            k if nodes::radius(k) => {
                boolean
                    || matches!(
                        b.exprs().get(unwrap_group(b, e)),
                        Some(HirExpr::Literal(Literal::Str(_) | Literal::RawStr(_)))
                    )
            }
            "dense" | "selectable" => numeric.is_some(),
            "opacity"
            | "role"
            | "cursor"
            | "ime_purpose"
            | "font_size"
            | "line_height"
            | "letter_spacing"
            | "text_decoration_thickness"
            | "text_underline_offset" => boolean,
            "max_lines" => numeric.is_some_and(|(v, _)| v < 1. || v.fract() != 0.),
            "heading_level" => {
                let mut invalid_leaf = false;
                for leaf in branches(b, e) {
                    let leaf_bool = matches!(
                        b.exprs().get(unwrap_group(b, leaf)),
                        Some(HirExpr::Literal(Literal::Bool(_)))
                    );
                    let leaf_bad = leaf_bool
                        || number(b, leaf)
                            .is_some_and(|(v, _)| !(1.0..=6.0).contains(&v) || v.fract() != 0.)
                        || integer(b, leaf, env).is_some_and(|v| !(1..=6).contains(&v));
                    if leaf_bad {
                        if leaf != unwrap_group(b, e) {
                            self.push_error(
                                self.expr_span(leaf),
                                "E205",
                                "invalid value for heading_level",
                            );
                        } else {
                            invalid_leaf = true;
                        }
                    }
                }
                invalid_leaf
            }
            "min_lines" => {
                numeric.is_some_and(|(v, _)| !(1.0..=64.0).contains(&v) || v.fract() != 0.)
            }
            "max_length" | "caret_blink_ms" => numeric
                .is_some_and(|(v, _)| !(0.0..=f64::from(u32::MAX)).contains(&v) || v.fract() != 0.),
            "aspect_ratio" => numeric.is_some_and(|(v, _)| v <= 0.),
            "fit_tolerance" => dot_member_name(b, e).is_some_and(|m| m != "infinite"),
            "text_outline" | "text_shadow" => {
                matches!(b.exprs().get(e),Some(HirExpr::Record(args)) if args.get(b.args()).unwrap_or_default().iter().any(|a|matches!(*a,HirArg::Named(_,v) if matches!(b.exprs().get(v),Some(HirExpr::Literal(Literal::Bool(_)))))))
            }
            _ => false,
        };
        if invalid {
            self.push_error(span, "E205", format!("invalid value for {key}"));
        }
        if self.body.root().kind == ItemKind::Keyframes
            && (boolean
                || numeric.is_some_and(|(v, u)| {
                    !(v as f32).is_finite()
                        || match key {
                            "x" | "y" => {
                                !matches!(u, "dp" | "px" | "rem" | "vw" | "vh" | "%") && v != 0.
                            }
                            "rotate" => !matches!(u, "deg" | "rad" | "turn") && v != 0.,
                            "opacity" | "scale" => !matches!(u, "" | "%"),
                            _ => false,
                        }
                }))
        {
            self.push_error(span, "E205", format!("invalid keyframe value for {key}"));
        }
        if tag == Some("render_slot")
            && key == "id"
            && (integer(b, e, env).is_some_and(|v| u32::try_from(v).is_err())
                || matches!(b.exprs().get(e),Some(HirExpr::Literal(l)) if !matches!(l,Literal::Int(_))))
        {
            self.push_error(span, "E205", "render_slot id must fit in u32");
        }
        if let Some(prop) = property
            && prop.source_fields().is_some()
        {
            self.record_sources(prop, e, env);
        }
        if matches!(key, "cols" | "rows" | "columns")
            && (tag.is_none() || matches!(tag, Some("grid" | "grid_lanes")))
        {
            self.grid(e, env, tag == Some("grid_lanes"));
        }
        if matches!(key, "grid_col" | "grid_row" | "col_span" | "row_span")
            && integer(b, e, env).is_some_and(|n| !(1..=64).contains(&n))
        {
            self.push_error(span, "E309", format!("{key} must be in 1..=64"));
        }
        if key == "corner_smoothing" {
            if let Some((v, "%")) = number(b, e)
                && !(0.0..=100.0).contains(&v)
            {
                self.push_error(span, "E214", "percentage must be in 0..=100%");
            } else if number(b, e)
                .is_some_and(|(v, u)| u != "%" && (!u.is_empty() || !(0.0..=1.0).contains(&v)))
                || matches!(b.exprs().get(e), Some(HirExpr::Literal(Literal::Null)))
            {
                self.push_error(span, "E205", "corner_smoothing expects a ratio");
            }
        }
        if matches!(key, "text_gradient" | "border_gradient" | "bg_gradient") {
            self.gradient(e);
        }
        let choices = if context != nodes::PropertyAuthoringContext::Skin
            && matches!(key, "overflow" | "overflow_x" | "overflow_y")
        {
            nodes::builtin_property_keywords(key)
        } else {
            nodes::property_keywords(if native.is_some() { tag } else { element }, key, context)
        }
        .filter(|c| !c.is_empty());
        if let Some(choices) = choices {
            for leaf in leaves(b, e, env) {
                let invalid = match b.exprs().get(leaf) {
                    Some(HirExpr::DotMember {
                        name,
                        has_argument_list,
                        ..
                    }) => {
                        (*has_argument_list && matches!(native, Some(Native::Keyword(_))))
                            || b.text(*name).is_none_or(|n| !choices.contains(&n))
                    }
                    Some(HirExpr::Literal(Literal::Str(n) | Literal::RawStr(n))) => {
                        if matches!(key, "role" | "a11y_role") {
                            b.text(*n)
                                .and_then(crate::sema::decode_literal_string)
                                .is_none_or(|s| !choices.contains(&s.as_str()))
                        } else {
                            matches!(
                                key,
                                "display"
                                    | "font_style"
                                    | "sampling"
                                    | "mask"
                                    | "blend_mode"
                                    | "text_decoration"
                                    | "text_decoration_style"
                            )
                        }
                    }
                    Some(HirExpr::Literal(Literal::Int(_) | Literal::Float(_))) => {
                        !matches!(key, "w" | "h" | "len" | "size")
                    }
                    _ => false,
                };
                if invalid {
                    self.push_error(
                        self.expr_span(leaf),
                        "E205",
                        if key == "display" {
                            "display expects .auto, .none or .contents".into()
                        } else {
                            format!("invalid keyword for {key}")
                        },
                    );
                }
            }
        }
        let ty = if matches!(native, Some(Native::Keyword(_)))
            && let Some(ty) = self.controller_enum_type(key, e, env)
        {
            return ty;
        } else if property == Some(BuiltinProp::Skin) {
            self.check_skin_prop_expr(e, env)
        } else if matches!(native, Some(Native::Scalar | Native::ScalarOr(_))) {
            self.check_expr(e, env, None)
        } else if property == Some(BuiltinProp::BoxShadow) {
            self.check_shadows(e, env)
        } else if property == Some(BuiltinProp::TextStyle) {
            let hint = self.resolver.types.text_style();
            self.check_expr(e, env, Some(hint))
        } else if let Some(hint) = property.and_then(|p| self.record_hint(p, e)) {
            self.check_expr(e, env, Some(hint))
        } else {
            self.check_property(property.map(BuiltinProp::as_str).unwrap_or(key), e, env)
        };
        if property == Some(BuiltinProp::ScrollBounce) {
            self.bounce(e, env);
        }
        let t = &self.resolver.types;
        let base = t.strip_option(ty);
        let prim = t.as_primitive(base);
        let scalar = matches!(
            prim,
            Some(PrimitiveType::Number | PrimitiveType::Int | PrimitiveType::Ratio)
        );
        let valid = if t.is_indeterminate(ty) {
            true
        } else if t.is_null(ty) {
            property.is_none_or(|p| p.source_nullable() && p.accepts_host(tag.unwrap_or_default()))
        } else if t.is_option(ty) && property.is_some_and(|p| !p.source_nullable()) {
            prim == Some(PrimitiveType::Bool)
                && property.is_some_and(|p| p.accepts_optional_bool_port(tag.unwrap_or_default()))
        } else {
            match native {
                Some(Native::Exact(id)) => {
                    let want = self.type_from_abi_id(id);
                    self.resolver.types.is_unknown(want)
                        || base == self.resolver.types.strip_option(want)
                        || (scalar
                            && self.resolver.types.as_primitive(want)
                                == Some(PrimitiveType::Number))
                }
                Some(Native::Scalar) => scalar,
                Some(Native::ScalarOr(id)) => scalar || base == self.type_from_abi_id(id),
                Some(Native::NumberList) => t.list_elem(base).is_some_and(|el| {
                    matches!(
                        t.as_primitive(el),
                        Some(PrimitiveType::Number | PrimitiveType::Int)
                    )
                }),
                _ => {
                    use PrimitiveType as P;
                    let domain = property.map(BuiltinProp::domain);
                    let length = matches!(prim, Some(P::Length | P::NonPercentLength));
                    let dot = dot_member_name(b, unwrap_group(b, e));
                    match domain {
                        _ if matches!(key, "min" | "max") => false,
                        Some(D::Bool) => prim == Some(P::Bool),
                        Some(D::Int) => prim == Some(P::Int),
                        Some(D::Number | D::Opacity | D::Ratio) => scalar,
                        Some(D::Keyword) => {
                            (prim == Some(P::U64)
                                && choices.is_some_and(|cases| self.keyword_value(e, env, cases)))
                                || matches!(t.get(base), TypeKind::Nominal(def) if def.origin.is_none() && def.kind==NominalKind::Enum && nodes::builtin_property_keywords(key).is_some_and(|cases| def.members.iter().all(|(n,_)|cases.iter().any(|c|c.eq_ignore_ascii_case(n)))))
                                || (matches!(
                                    key,
                                    "role"
                                        | "a11y_role"
                                        | "visible_chars_mode"
                                        | "nine_slice_x"
                                        | "nine_slice_y"
                                ) && prim == Some(P::String))
                                || (matches!(key, "pixel_snap" | "aria_current")
                                    && prim == Some(P::Bool))
                        }
                        Some(D::String) => prim == Some(P::String),
                        Some(D::RichText) => prim == Some(P::RichText),
                        Some(D::Color) => {
                            prim == Some(P::Color) || matches!(dot, Some("inherit" | "transparent"))
                        }
                        Some(D::Angle) => prim == Some(P::Angle),
                        Some(D::Toggle) => {
                            prim == Some(P::Bool)
                                || (prim == Some(P::U64)
                                    && nodes::builtin_property_keywords(key)
                                        .is_some_and(|cases| self.keyword_value(e, env, cases)))
                        }
                        Some(D::Size) => length || prim == Some(P::Size),
                        Some(D::UpperBound) => length || prim == Some(P::UpperBound),
                        Some(D::Radius) => {
                            length || matches!(dot, Some("parent_radius" | "concentric"))
                        }
                        Some(D::Insets | D::Record)
                            if property.and_then(BuiltinProp::source_fields).is_some() =>
                        {
                            let prop = property.unwrap();
                            // Component border actuals are projected by name before
                            // reaching native properties, independent of struct order.
                            let projected_border = target
                                .is_some_and(|target| target.component_call)
                                && crate::sema::border_fields(key).is_some();
                            matches!(t.get(base), TypeKind::Nominal(def) if def.kind == NominalKind::Struct
                                && ((prop == BuiltinProp::ScrollBounce && def.members.len() == fret_loader::schema::scroll_bounce_record::FIELDS.len())
                                    || (projected_border && !def.members.is_empty()))
                                && def.members.iter().all(|(name, ty)| ty.is_some_and(|ty| self.record_field_valid(prop, name, ty))))
                                || (domain == Some(D::Insets) && length)
                                || matches!(t.get(base), TypeKind::Record(fields) if fields.iter().all(
                                    |(key, ty)| self.record_field_valid(prop, key, *ty)
                                ))
                        }
                        Some(D::Tolerance) => length || dot == Some("infinite"),
                        Some(D::NonPercentLength) => prim == Some(P::NonPercentLength),
                        Some(D::Length) => {
                            length || (key.starts_with("margin_") && dot == Some("auto"))
                        }
                        Some(D::RatioScale) => {
                            prim == Some(P::RatioScale)
                                || (key == "line_height" && self.valid_line_height(e, env, base))
                        }
                        Some(D::U64) => prim == Some(P::U64),
                        Some(D::Gradient) => prim == Some(P::Gradient),
                        Some(D::Duration) => prim == Some(P::Duration),
                        Some(D::AssetIcon) => prim == Some(P::AssetIcon),
                        Some(D::AssetImage) => matches!(prim, Some(P::AssetImage | P::String)),
                        Some(D::Paint) => {
                            matches!(prim, Some(P::Color | P::Gradient))
                                || dot == Some("transparent")
                        }
                        Some(D::TextStyle) => t.opaque_style(base),
                        Some(D::Cursor) => {
                            matches!(prim, Some(P::AssetCursor | P::String))
                                || (prim == Some(P::U64)
                                    && nodes::builtin_property_keywords(key)
                                        .is_some_and(|cases| self.keyword_value(e, env, cases)))
                        }
                        Some(D::Key) => {
                            matches!(t.get(base), TypeKind::TypeParam { .. })
                                || matches!(prim, Some(P::Int | P::U64 | P::String))
                                || t.is_unit_enum(base)
                        }
                        Some(D::References) => {
                            matches!(prim, Some(P::U64 | P::String))
                                || t.list_elem(base).is_some_and(|el| {
                                    matches!(t.as_primitive(el), Some(P::U64 | P::String))
                                })
                        }
                        Some(D::Shadows | D::Tracks) => {
                            t.list_elem(base).is_some()
                                || domain == Some(D::Tracks)
                                    && matches!(
                                        prim,
                                        Some(P::TrackSize | P::Int | P::Length | P::Size)
                                    )
                        }
                        Some(D::Record)
                            if property == Some(BuiltinProp::BgImage)
                                && prim == Some(P::AssetImage) =>
                        {
                            true
                        }
                        Some(D::Record) => matches!(
                            t.get(base),
                            TypeKind::Record(_) | TypeKind::Tuple(_) | TypeKind::Nominal(_)
                        ),
                        Some(D::Insets) => length,
                        Some(D::Skin) => {
                            prim == Some(P::U64)
                                || matches!(
                                    t.get(base),
                                    TypeKind::List(_) | TypeKind::Tuple(_) | TypeKind::Nominal(_)
                                )
                        }
                        Some(D::Contextual) => match property {
                            Some(BuiltinProp::ClipPath) => t.list_elem(base).is_some(),
                            Some(BuiltinProp::DropKinds) => {
                                matches!(prim, Some(P::Int | P::U64 | P::String))
                                    || matches!(
                                        t.get(base),
                                        TypeKind::List(_) | TypeKind::Record(_)
                                    )
                            }
                            Some(BuiltinProp::DragHandle) => {
                                matches!(prim, Some(P::Bool | P::Int | P::U64))
                                    || t.list_elem(base).is_some_and(|el| {
                                        matches!(t.as_primitive(el), Some(P::Int | P::U64))
                                    })
                            }
                            Some(BuiltinProp::DragPreview) => {
                                matches!(prim, Some(P::U64 | P::String))
                            }
                            Some(BuiltinProp::InspectorRow) => {
                                prim == Some(P::String)
                                    || matches!(
                                        t.get(base),
                                        TypeKind::Record(_) | TypeKind::Nominal(_)
                                    )
                            }
                            Some(BuiltinProp::Content | BuiltinProp::Value) => {
                                !matches!(prim, Some(P::UpperBound | P::Size))
                            }
                            _ => false,
                        },
                        None if nodes::radius(key) => length,
                        None => true,
                    }
                }
            }
        };
        if !valid && self.resolver.diagnostics.len() == before {
            let found = self.resolver.types.label(ty);
            let help = match key {
                "bg" | "color" | "border_color" => {
                    "Use a color literal such as `#2563eb` or a Color token.".to_owned()
                }
                "w" | "h" => "Use a size such as `24dp`, `.fit` or `.fill`.".to_owned(),
                _ => format!(
                    "Check the accepted values for `{key}` with `fret docs {}`.",
                    tag.unwrap_or("row")
                ),
            };
            self.resolver.error_at_with_help(self.owner, e, "E205",
                format!("expression type does not match its destination: invalid expression type for {key}, found {found}"), Some(&help));
        }
        ty
    }
    // Bounce bounds apply to the authored resistance before ratio saturation.
    fn bounce_constant(
        &mut self,
        key: &str,
        value: ExprId,
        env: &LocalEnv,
    ) -> Option<(f64, Option<u32>)> {
        if key == "resistance"
            && let Some(&HirExpr::Call { callee, args }) = self.body.exprs().get(value)
            && body_path_string(self.body, callee).as_deref() == Some("ratio")
            && !matches!(
                self.binding_targets.get(&value.index()),
                Some(BindingTarget::Declaration(_, ItemKind::Fn | ItemKind::Skin))
            )
            && let [HirArg::Value(input)] = args.get(self.body.args())?
        {
            return self.clamp_constant(*input, env);
        }
        self.clamp_constant(value, env)
    }

    fn bounce(&mut self, e: ExprId, env: &LocalEnv) {
        use fret_loader::schema::scroll_bounce_record::*;
        let b = self.body;
        for record in leaves(b, e, env) {
            if matches!(b.exprs().get(record), Some(HirExpr::Literal(Literal::Null))) {
                continue;
            }
            for (key, _) in FIELDS {
                let mut pending = vec![record];
                let mut seen = BTreeSet::new();
                while let Some(id) = pending.pop() {
                    if !seen.insert(id) {
                        continue;
                    }
                    let Some(HirExpr::Record(args)) = b.exprs().get(id) else {
                        if self.expr_types[id.index()].is_some_and(|ty| {
                            self.resolver
                                .types
                                .field(self.resolver.types.strip_option(ty), key)
                                .is_some()
                        }) {
                            continue;
                        }
                        self.push_error(
                            self.expr_span(id),
                            "E205",
                            format!("missing field {key} in scroll_bounce"),
                        );
                        continue;
                    };
                    // Only the last writer of each field reaches the runtime.
                    match args.get(b.args()).unwrap_or_default().iter().rev().find(
                        |arg| match **arg {
                            HirArg::Named(k, _) => b.text(k) == Some(key),
                            HirArg::Spread(s) => self.expr_types[s.index()]
                                .is_some_and(|ty| self.resolver.types.field(ty, key).is_some()),
                            _ => false,
                        },
                    ) {
                        Some(HirArg::Spread(s)) => pending.extend(leaves(b, *s, env)),
                        Some(HirArg::Named(_, v)) => {
                            for value in leaves(b, *v, env) {
                                let valid_domain = key != "max_overscroll"
                                    || MAX_OVERSCROLL_DOMAIN != D::NonPercentLength
                                    || self.non_percent_length(value, env);
                                let valid = valid_domain
                                    && self.bounce_constant(key, value, env).is_none_or(
                                        |(x, unit)| match key {
                                            "resistance" => RESISTANCE.contains(&if unit
                                                == Some(crate::sema::types::LENGTH_UNIT_PERCENT)
                                            {
                                                x / 100.0
                                            } else {
                                                x
                                            }),
                                            "response" => RESPONSE.contains(&x),
                                            "damping" => DAMPING.contains(&x),
                                            "max_overscroll" => {
                                                unit != Some(
                                                    crate::sema::types::LENGTH_UNIT_PERCENT,
                                                ) && x >= *MAX_OVERSCROLL.start()
                                                    && (unit != Some(fret_loader::LEN_TAG_PX)
                                                        || MAX_OVERSCROLL.contains(&x))
                                            }
                                            _ => true,
                                        },
                                    );
                                if !valid {
                                    self.push_error(
                                        self.expr_span(value),
                                        "E205",
                                        format!("invalid scroll_bounce {key}"),
                                    );
                                }
                            }
                        }
                        _ => self.push_error(
                            self.expr_span(id),
                            "E205",
                            format!("missing field {key} in scroll_bounce"),
                        ),
                    }
                }
            }
        }
    }
    fn gradient(&mut self, e: ExprId) {
        let b = self.body;
        match b.exprs().get(e) {
            Some(HirExpr::Call { args, .. }) => {
                for a in args.get(b.args()).unwrap_or_default() {
                    if let HirArg::Named(_, v) | HirArg::Value(v) = *a
                        && let Some(HirExpr::List(stops)) = b.exprs().get(v)
                    {
                        let stops = stops.get(b.args()).unwrap_or_default();
                        if !(2..=8).contains(&stops.len()) {
                            self.push_error(
                                self.expr_span(v),
                                "E205",
                                "gradient requires 2 to 8 stops",
                            );
                        }
                        for stop in stops {
                            if let HirArg::Value(x) = *stop
                                && let Some(HirExpr::Tuple(pair)) = b.exprs().get(x)
                                && let Some(HirArg::Value(p)) =
                                    pair.get(b.args()).and_then(|s| s.last())
                                && number(b, *p).is_some_and(|(v, u)| u == "%" && v > 100.0)
                            {
                                self.push_error(
                                    self.expr_span(*p),
                                    "E214",
                                    "invalid gradient stop percentage",
                                );
                            }
                        }
                    }
                }
            }
            Some(HirExpr::Literal(l)) if *l != Literal::Null => {
                self.push_error(self.expr_span(e), "E205", "expected a gradient")
            }
            _ => {}
        }
    }

    fn check_shadows(&mut self, e: ExprId, env: &LocalEnv) -> TypeId {
        crate::hir::worklist::run(
            self,
            (e, ExprScope::Root(env)),
            async |mut frame, (e, scope)| {
                let env = &scope;
                let b = frame.body;
                let list = frame.property_hint("box_shadow").expect("shadow domain");
                let elem = frame.resolver.types.list_elem(list).expect("shadow list");
                match b.exprs().get(unwrap_group(b, e)).copied() {
                    Some(HirExpr::Ternary {
                        cond,
                        then_expr,
                        else_expr,
                    }) => {
                        let boolean = frame.prim(PrimitiveType::Bool);
                        frame.check_expr_assigned(cond, env, boolean);
                        frame.child((then_expr, env.clone())).await;
                        frame.child((else_expr, env.clone())).await;
                    }
                    Some(HirExpr::Match { input, arms }) => {
                        let ty = frame.check_expr(input, env, None);
                        let mut pats = Vec::new();
                        for a in b.block(arms).unwrap_or_default() {
                            if let HirStmt::ValueArm(sc) = *a
                                && let Some([HirStmt::Pattern(p), HirStmt::Expr(v)]) = b.block(sc)
                            {
                                let mut local = (**env).clone();
                                frame.bind_match_pattern(*p, ty, &mut local);
                                frame
                                    .child((*v, ExprScope::Nested(std::rc::Rc::new(local))))
                                    .await;
                                pats.push(*p);
                            }
                        }
                        frame.check_match_exhaustiveness(input, ty, &pats);
                    }
                    Some(HirExpr::List(args)) => {
                        let a = args.get(b.args()).unwrap_or_default();
                        if a.len() > 4 {
                            frame.expr_error(e, "E205", "box_shadow supports at most 4 layers");
                        }
                        for arg in a {
                            if let HirArg::Value(v) = *arg {
                                frame.shadow_layer(v, elem, env);
                            }
                        }
                    }
                    Some(HirExpr::Record(_)) => frame.shadow_layer(e, elem, env),
                    Some(HirExpr::Literal(Literal::Null)) => {
                        frame.check_expr(e, env, None);
                    }
                    _ => {
                        let ty = frame.check_expr(e, env, None);
                        let inner = frame.resolver.types.list_elem(ty).unwrap_or(ty);
                        if inner != TypeId::ERROR && !frame.shadow_record(inner) {
                            frame.expr_error(e, "E205", "box_shadow requires shadow records");
                        }
                        return if ty == TypeId::ERROR { ty } else { list };
                    }
                }
                if let Some(slot) = frame.expr_types.get_mut(e.index()) {
                    *slot = Some(list);
                }
                list
            },
        )
    }
    fn shadow_layer(&mut self, e: ExprId, elem: TypeId, env: &LocalEnv) {
        let b = self.body;
        let ty = self.check_expr(e, env, Some(elem));
        let valid = if let Some(HirExpr::Record(a)) = b.exprs().get(unwrap_group(b, e)) {
            let keys = a.get(b.args()).unwrap_or_default();
            let mut color = false;
            keys.iter().all(|a| {
                let HirArg::Named(n, _) = *a else {
                    return false;
                };
                let Some(k) = b.text(n) else {
                    return false;
                };
                color |= k == "color";
                self.resolver.types.field(elem, k).is_some()
            }) && color
        } else {
            self.shadow_record(ty)
        };
        if ty != TypeId::ERROR && !valid {
            self.push_error(self.expr_span(e), "E205", "invalid box_shadow layer");
        }
    }
    fn shadow_record(&self, ty: TypeId) -> bool {
        let t = &self.resolver.types;
        let TypeKind::Nominal(def) = t.get(ty) else {
            return false;
        };
        def.kind == NominalKind::Struct
            && def.members.iter().any(|(n, _)| n == "color")
            && def.members.iter().all(|(n, v)| {
                v.is_some_and(|ty| self.record_field_valid(BuiltinProp::BoxShadow, n, ty))
            })
    }
    fn grid(&mut self, e: ExprId, env: &LocalEnv, lanes: bool) {
        let b = self.body;
        if let Some(HirExpr::Ident(s)) = b.exprs().get(unwrap_group(b, e))
            && let Some(local) = b.text(*s).and_then(|n| env.locals.get(n))
            && self.resolver.types.list_elem(local.ty).is_some_and(|t| {
                self.resolver.types.as_primitive(t) != Some(PrimitiveType::TrackSize)
            })
        {
            self.push_error(self.expr_span(e), "E205", "expected a list of TrackSize");
        }
        if matches!(
            b.exprs().get(unwrap_group(b, e)),
            Some(HirExpr::Ternary { .. } | HirExpr::Match { .. })
        ) {
            for leaf in branches(b, e) {
                self.grid(leaf, env, lanes);
            }
            return;
        }
        let n = if let Some(HirExpr::List(args)) = b.exprs().get(unwrap_group(b, e)) {
            let tracks = args.get(b.args()).unwrap_or_default();
            let auto_count = tracks.iter().filter(|arg|{
                let HirArg::Value(id)=**arg else{return false};
                let Some(HirExpr::Call{callee,args})=b.exprs().get(id) else{return false};
                body_path_string(b,*callee).as_deref()==Some("repeat") && matches!(args.get(b.args()).and_then(|a|a.first()),Some(HirArg::Value(n)) if matches!(dot_member_name(b,*n),Some("auto_fit"|"auto_fill")))
            }).count();
            if auto_count > 1 {
                self.push_error(
                    self.expr_span(e),
                    "E309",
                    "only one auto-repeat is allowed per axis",
                );
            }
            tracks.iter().fold(0i64, |acc, a| {
                acc.saturating_add(match *a {
                    HirArg::Value(x) => self.grid_track(x, env, lanes, true),
                    _ => 1,
                })
            })
        } else {
            self.grid_track(e, env, lanes, true)
        };
        if !(1..=64).contains(&n) {
            self.push_error(self.expr_span(e), "E309", "grid requires 1..=64 tracks");
        }
    }
    fn grid_track(&mut self, e: ExprId, env: &LocalEnv, lanes: bool, repeat: bool) -> i64 {
        crate::hir::worklist::run(self, (e, repeat), async |mut frame, (e, repeat)| {
            let b = frame.body;
            let mut max = 0;
            for id in branches(b, e) {
                let mut n = 1;
                let valid = match b.exprs().get(id).copied() {
                    Some(HirExpr::Call { callee, args }) => match (
                        body_path_string(b, callee).as_deref(),
                        args.get(b.args()).unwrap_or_default(),
                    ) {
                        (Some("repeat"), [HirArg::Value(count), HirArg::Value(track)])
                            if repeat =>
                        {
                            frame.child((*track, false)).await;
                            if matches!(dot_member_name(b, *count), Some("auto_fill" | "auto_fit"))
                            {
                                if !fixed_bound(b, *track, lanes) {
                                    frame.expr_error(
                                        *track,
                                        "E205",
                                        "auto-repeat requires a positive fixed bound",
                                    );
                                }
                                true
                            } else if let Some(count) = integer(b, *count, env) {
                                n = count;
                                if !(1..=64).contains(&count) {
                                    frame.expr_error(
                                        id,
                                        "E309",
                                        "repeat must expand to 1..=64 tracks",
                                    );
                                }
                                true
                            } else {
                                !matches!(
                                    b.exprs().get(*count),
                                    Some(HirExpr::Literal(_) | HirExpr::DotMember { .. })
                                )
                            }
                        }
                        (Some("fr"), [HirArg::Value(_)]) => true,
                        (Some("fit_content"), [HirArg::Value(x)]) => {
                            let source = body_path_string(b, *x)
                                .and_then(|name| env.immutable.get(&name))
                                .copied()
                                .unwrap_or(*x);
                            if has_relative_unit(b, *x, env)
                                || frame
                                    .projected_values(source, env)
                                    .iter()
                                    .any(|v| has_relative_unit(b, *v, env))
                            {
                                frame.expr_error(
                                    *x,
                                    "E205",
                                    "fit_content expects a non-percent Length",
                                );
                            }
                            true
                        }
                        (Some("minmax"), [HirArg::Value(lo), HirArg::Value(hi)]) => {
                            frame.child((*lo, false)).await;
                            frame.child((*hi, false)).await;
                            !matches!(number(b, *lo), Some((_, "fr")))
                                && !matches!(b.exprs().get(*lo),Some(HirExpr::Call{callee,..}) if matches!(body_path_string(b,*callee).as_deref(),Some("fr"|"fit_content")))
                        }
                        _ => false,
                    },
                    Some(HirExpr::Literal(Literal::Length(_))) => true,
                    Some(HirExpr::Literal(_)) => integer(b, id, env) == Some(0),
                    Some(HirExpr::DotMember {
                        name,
                        has_argument_list,
                        ..
                    }) => !has_argument_list && b.text(name) == Some("fit"),
                    Some(HirExpr::Ident(s)) => {
                        b.text(s).and_then(|n| env.locals.get(n)).is_none_or(|l| {
                            frame.resolver.types.as_primitive(l.ty) != Some(PrimitiveType::Size)
                        })
                    }
                    Some(HirExpr::List(_) | HirExpr::Record(_)) => false,
                    _ => true,
                };
                if !valid {
                    frame.expr_error(id, "E205", "invalid grid track");
                }
                max = max.max(n);
            }
            max
        })
    }
}
fn fixed_bound(b: &BodyHir, id: ExprId, lanes: bool) -> bool {
    let mut pending = vec![(id, lanes)];
    while let Some((id, lanes)) = pending.pop() {
        if let Some((v, unit)) = number(b, id) {
            if v > 0.0 && unit != "fr" {
                return true;
            }
        } else if let Some(HirExpr::Call { callee, args }) = b.exprs().get(id) {
            match body_path_string(b, *callee).as_deref() {
                Some("minmax") => {
                    let args = args.get(b.args()).unwrap_or_default();
                    if lanes
                        && args.iter().all(
                            |a| matches!(*a,HirArg::Value(x) if dot_member_name(b,x)==Some("fit")),
                        )
                    {
                        return true;
                    }
                    for &arg in args.iter().rev() {
                        if let HirArg::Value(x) = arg {
                            pending.push((x, false));
                        }
                    }
                }
                Some("fit_content") if lanes => return true,
                _ => {}
            }
        } else if lanes && dot_member_name(b, id) == Some("fit") {
            return true;
        }
    }
    false
}
fn has_relative_unit(b: &BodyHir, id: ExprId, env: &LocalEnv) -> bool {
    let mut pending = vec![id];
    let mut seen = BTreeSet::new();
    while let Some(e) = pending.pop() {
        if !seen.insert(e) {
            continue;
        }
        match b.exprs().get(unwrap_group(b, e)) {
            Some(HirExpr::Binary { lhs, rhs, .. }) => pending.extend([*lhs, *rhs]),
            Some(HirExpr::Ident(s)) => {
                pending.extend(b.text(*s).and_then(|n| env.immutable.get(n)).copied())
            }
            _ if matches!(number(b, e), Some((_, "%" | "fr"))) => return true,
            _ => {}
        }
    }
    false
}
