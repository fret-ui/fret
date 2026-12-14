//! Typecheck directive arguments and emit their runtime bindings.

use fret_loader::schema::*;

use super::*;
use crate::emit::dag::ARITH_PCT;

const ANIMATION_DIRECTIONS: &[&str] = &["normal", "reverse", "alternate", "alternate_reverse"];

fn valid_virtual_extent(value: &Expr) -> bool {
    fn uses_percent_length(value: &Expr) -> bool {
        if value.ty == TY_LENGTH_ID
            && scalar(value).is_some_and(|bits| expr::length_parts(bits).0 == expr::LENGTH_PERCENT)
        {
            return true;
        }
        match &value.kind {
            ExprKind::Unary { value, .. } => uses_percent_length(value),
            ExprKind::Binary { left, right, .. } | ExprKind::Coalesce { left, right } => {
                uses_percent_length(left) || uses_percent_length(right)
            }
            ExprKind::Apply {
                opcode: OP_PURE_ARITH,
                mode: ARITH_PCT,
                ..
            } => true,
            ExprKind::Apply { args, .. } => args.iter().any(uses_percent_length),
            ExprKind::Branch { condition, yes, no } => {
                uses_percent_length(condition)
                    || uses_percent_length(yes)
                    || uses_percent_length(no)
            }
            _ => false,
        }
    }

    if value.ty != TY_LENGTH_ID || uses_percent_length(value) {
        return false;
    }
    scalar(value).is_none_or(|bits| {
        let (unit, size) = expr::length_parts(bits);
        let size = f32::from_bits(size);
        unit != expr::LENGTH_PERCENT && size.is_finite() && size > 0.0
    })
}

fn keyword_domain(directive: &str, key: &str) -> Option<&'static [&'static str]> {
    Some(match (directive, key) {
        ("container", "axis") => ContainerAxisKeyword::NAMES,
        ("portal_host", "space") => PortalSpaceKeyword::NAMES,
        ("portal_host", "clip") => PortalClipKeyword::NAMES,
        ("portal_host", "modal") => PortalModalKeyword::NAMES,
        ("anchor_to", "placement") => AnchorPlacementKeyword::NAMES,
        ("anchor_to", "collision") => AnchorCollisionKeyword::NAMES,
        ("anchor_to", "behind") => AnchorBehindKeyword::NAMES,
        ("anchor_to", "offscreen") => AnchorOffscreenKeyword::NAMES,
        ("anchor_to", "fallback") => AnchorFallbackKeyword::NAMES,
        ("anchor_to", "hide_when_clipped") => AnchorVisibilityKeyword::NAMES,
        ("focus", "scope") => FocusScopeKeyword::NAMES,
        ("focus", "unavailable") => FocusUnavailableKeyword::NAMES,
        ("animation", "phase") => AnimPhaseKeyword::NAMES,
        ("animation", "fill") => AnimFillKeyword::NAMES,
        ("animation", "reduced_motion") => AnimReducedMotionKeyword::NAMES,
        ("animation", "direction") => ANIMATION_DIRECTIONS,
        _ => return None,
    })
}

fn keyword_aliases(directive: &str, key: &str) -> &'static [&'static str] {
    // These spellings are used by existing v1 sources and runtime projections.
    match (directive, key) {
        ("portal_host", "clip") => &["surface"],
        ("portal_host", "modal") => &["surface", "none"],
        ("focus", "scope") => &["roving"],
        ("focus", "unavailable") => &["auto", "block"],
        ("shortcut", "route") => &["focus", "hover_then_focus"],
        ("anchor_to", "offscreen") => &["visible", "clamp_rect", "clamp_ellipse"],
        _ => &[],
    }
}

impl Checker<'_> {
    pub(super) fn directive(
        &mut self,
        site: Site,
        env: &Env,
        directive: &ast::DirectiveAttachment,
    ) -> Option<()> {
        let payload = directive.payload()?;
        let d = directive.key().map(|k| key(&k)).unwrap_or_default();
        if d == "shortcut" {
            return self.shortcut(site, env, directive, payload.arguments());
        }
        let mut shader = None;
        let mut params = None;
        for (ordinal, a) in payload.arguments().enumerate() {
            let k = a.key().map(|k| key(&k)).unwrap_or_default();
            let ast = a.value()?;
            let needs_handle = matches!(
                (d.as_str(), k.as_str()),
                ("portal", "to") | ("anchor_to" | "attach_to", "target")
            ) || matches!(d.as_str(), "visual_from" | "anchor_to" | "attach_to")
                && ordinal == 0;
            let focus_link = d == "focus" && matches!(k.as_str(), "up" | "down" | "left" | "right");
            if needs_handle && !matches!(&ast, ast::Expr::Handle(_))
                || focus_link && !matches!(&ast, ast::Expr::Handle(_) | ast::Expr::DotEnum(_))
            {
                self.error(
                    site,
                    a.syntax(),
                    if matches!(d.as_str(), "portal" | "anchor_to") {
                        "E310"
                    } else {
                        "E205"
                    },
                    "directive requires a lexical NodeRef",
                );
                continue;
            }
            let value = match (d.as_str(), k.as_str()) {
                ("material", "") => {
                    let value = self.expr(site, env, ast, Some(TY_STRING_ID))?;
                    if !self.public(site, a.syntax(), &value, "material name", true) {
                        return None;
                    }
                    shader = Some(self.material_names(site, a.syntax(), &value)?);
                    Some(value)
                }
                ("material", "params") => {
                    let value = self.expr(site, env, ast, None)?;
                    if !self.public(site, a.syntax(), &value, "material params", true) {
                        return None;
                    }
                    params = Some(value.ty);
                    if self.role == PackageRole::Mod {
                        self.mod_material_params(site, a.syntax(), value)
                    } else {
                        Some(value)
                    }
                }
                ("input_seat", "" | "seat") => match ast {
                    ast::Expr::DotEnum(role) if role.arguments().next().is_none() => {
                        Some(string_expr(role.member()?.text().to_owned()))
                    }
                    _ => {
                        self.error(
                            site,
                            a.syntax(),
                            "E205",
                            "input_seat requires a named seat role",
                        );
                        None
                    }
                },
                ("focus", "request") => self
                    .expr(site, env, ast, Some(TY_INT_ID))
                    .filter(|value| self.public(site, a.syntax(), value, "focus request", false)),
                ("animation", "restart") => {
                    let value = self.expr(site, env, ast, None)?;
                    if !self.public(site, a.syntax(), &value, "animation restart", false) {
                        return None;
                    }
                    let ty = base(value.ty);
                    let discrete = matches!(ty, TY_BOOL_ID | TY_INT_ID | TY_U64_ID | TY_STRING_ID)
                        || self
                            .checked
                            .types
                            .get(ty)
                            .is_some_and(|ty| ty.kind == NominalTypeKind::Enum);
                    if !discrete {
                        self.error(
                            site,
                            a.syntax(),
                            "E205",
                            "animation restart requires a discrete value",
                        );
                        None
                    } else {
                        Some(value)
                    }
                }
                ("animation" | "transition", "curve")
                    if matches!(&ast, ast::Expr::DotEnum(curve)
                        if curve.arguments().next().is_none()
                            && curve.member().is_some_and(|name| matches!(name.text(), "steps" | "spring" | "cubic_bezier"))) =>
                {
                    self.error(
                        site,
                        a.syntax(),
                        "E205",
                        "this timing curve requires arguments",
                    );
                    None
                }
                (directive, key) if let Some(cases) = keyword_domain(directive, key) => {
                    self.directive_keyword(site, ast, directive, key, cases)
                }
                ("anchor_to", "gap" | "cross_offset" | "margin") => {
                    let syntax = ast.syntax().clone();
                    self.expr(site, env, ast, Some(TY_LENGTH_ID))
                        .filter(|value| self.public(site, &syntax, value, &k, true))
                }
                ("anchor_to", "limit_shift") => {
                    self.property(site, env, &k, ast, Some(TY_BOOL_ID), true)
                }
                ("anchor_to", "size") => {
                    let flags = anchor_size(ast.clone());
                    match flags.filter(|flags| flags & 3 != 3) {
                        Some(flags) => Some(constant(TY_U64_ID, flags)),
                        None => {
                            self.error(
                                site,
                                ast.syntax(),
                                "E205",
                                format!(
                                    "@anchor_to size expects compatible sizing keywords: {}",
                                    AnchorSizeKeyword::NAMES.join(", ")
                                ),
                            );
                            None
                        }
                    }
                }
                _ => self.property(site, env, &k, ast, None, true),
            };
            if let Some(v) = value {
                self.emit_value(site, a.syntax(), &format!("@{d}:{k}"), v, None);
            }
        }
        if let Some(names) = shader {
            self.record_material_shaders(site, directive.syntax(), names, params);
        }
        for option in payload.virtual_options() {
            let k = option.key().map(|k| key(&k)).unwrap_or_default();
            if let Some(e) = option.value() {
                let v = if k == "when" {
                    self.condition(site, env, e)
                } else {
                    let expected = match k.as_str() {
                        "rows" | "cols" | "capacity" | "overscan" | "frozen_rows"
                        | "frozen_cols" => Some(TY_INT_ID),
                        "extent" | "row_extent" | "col_extent" => Some(TY_LENGTH_ID),
                        "fill" if d == "animation" => Some(TY_U64_ID),
                        _ => property_type(&k),
                    };
                    self.property(site, env, &k, e, expected, true)
                };
                if let Some(v) = v.map(tokens::fold) {
                    if matches!(
                        k.as_str(),
                        "rows" | "cols" | "capacity" | "overscan" | "frozen_rows" | "frozen_cols"
                    ) && scalar(&v).is_none_or(|bits| {
                        (bits as i64)
                            < i64::from(matches!(k.as_str(), "rows" | "cols" | "capacity"))
                    }) {
                        self.error(
                            site,
                            option.syntax(),
                            "E205",
                            "virtual window budgets require a static integer in range",
                        );
                        continue;
                    }
                    if matches!(k.as_str(), "extent" | "row_extent" | "col_extent")
                        && !valid_virtual_extent(&v)
                    {
                        self.error(
                            site,
                            option.syntax(),
                            "E205",
                            "virtual extent requires a positive non-percent length",
                        );
                        continue;
                    }
                    self.emit_value(site, option.syntax(), &format!("@{d}:{k}"), v, None);
                }
            }
        }
        Some(())
    }

    fn directive_keyword(
        &mut self,
        site: Site,
        ast: ast::Expr,
        directive: &str,
        key: &str,
        cases: &[&str],
    ) -> Option<Expr> {
        let node = ast.syntax().clone();
        let aliases = keyword_aliases(directive, key);
        if let ast::Expr::DotEnum(choice) = structure::ungroup(ast)?
            && choice.arguments().next().is_none()
            && let Some(member) = choice.member()
        {
            let name = member.text();
            if cases.contains(&name) || aliases.contains(&name) {
                let name = match (directive, key, name) {
                    ("container", "axis", "size") => "both",
                    ("portal_host", "clip", "host") => "panel",
                    ("portal_host", "modal", "host") => "local",
                    ("portal_host", "clip" | "modal", "surface") => "viewport",
                    ("anchor_to", "offscreen", "clamp") => "clamp_rect",
                    ("anchor_to", "offscreen", "keep") => "visible",
                    (_, _, name) => name,
                };
                return Some(constant(TY_U64_ID, blake3_64(name.as_bytes())));
            }
        }
        let expected = cases
            .iter()
            .chain(aliases)
            .map(|name| format!(".{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.error(
            site,
            &node,
            "E205",
            format!("@{directive} {key} expects one of {expected}"),
        );
        None
    }

    fn shortcut(
        &mut self,
        site: Site,
        env: &Env,
        directive: &ast::DirectiveAttachment,
        mut args: impl Iterator<Item = ast::Arg>,
    ) -> Option<()> {
        let chord = args.next()?;
        let chord = self.expr(site, env, chord.value()?, Some(TY_STRING_ID))?;
        let target = args.next()?;
        let expr = target.value()?;
        let (name, values) = match expr {
            ast::Expr::Name(path) => (name(&path.name()?), Vec::new()),
            ast::Expr::Call(call) => (name(&call.name()?), call.arguments().collect::<Vec<_>>()),
            _ => {
                self.error(site, target.syntax(), "E205", "shortcut requires an action");
                return None;
            }
        };
        let Some((module, action)) = self
            .program
            .resolve(site.module, &name)
            .and_then(|symbol| Some((symbol.module, ast::Action::cast(symbol.node.clone())?)))
        else {
            self.error(
                site,
                target.syntax(),
                "E202",
                "shortcut action is undeclared",
            );
            return None;
        };
        let fields =
            self.payload_arguments(Site { module, ..site }, &Env::default(), action.payload())?;
        let host = action
            .host_name()
            .and_then(string)
            .unwrap_or_else(|| decl_name(action.syntax()));
        let syntax = directive.syntax();
        self.emit_value(site, syntax, "chord", chord, None);
        self.emit_value(site, syntax, "action", string_expr(host), None);
        let mut written = BTreeSet::new();
        for (ordinal, arg) in values.into_iter().enumerate() {
            let Some((index, ty)) = port_argument(&fields, arg.key(), ordinal)
                .filter(|(index, _)| written.insert(*index))
            else {
                self.error(
                    site,
                    arg.syntax(),
                    "E205",
                    "invalid shortcut action argument",
                );
                return None;
            };
            let name = fields.get(index)?.0.as_deref().map_or_else(
                || "positional".to_owned(),
                |name| format!("argument:{name}"),
            );
            let value = self.expr(site, env, arg.value()?, Some(ty))?;
            if self.public(site, arg.syntax(), &value, "shortcut payload", false) {
                self.portable_action_payload(site, arg.syntax(), &value);
                self.emit_value(site, syntax, &name, value, None);
            }
        }
        if written.len() != fields.len() {
            self.error(
                site,
                target.syntax(),
                "E205",
                "missing shortcut action arguments",
            );
        }
        for arg in args {
            let name = key(&arg.key()?);
            let ast = arg.value()?;
            let value = match name.as_str() {
                "route" => self.directive_keyword(
                    site,
                    ast,
                    "shortcut",
                    &name,
                    ShortcutRouteKeyword::NAMES,
                ),
                "allow_in_text_input" => self.expr(site, env, ast, Some(TY_BOOL_ID)),
                _ => {
                    self.error(site, arg.syntax(), "E205", "unknown shortcut option");
                    continue;
                }
            };
            let Some(value) = value else {
                continue;
            };
            self.emit_value(site, syntax, &name, value, None);
        }
        Some(())
    }
}

fn anchor_size(value: ast::Expr) -> Option<u64> {
    match structure::ungroup(value)? {
        ast::Expr::DotEnum(choice) if choice.arguments().next().is_none() => {
            Some(AnchorSizeKeyword::from_name(choice.member()?.text())?.flags())
        }
        ast::Expr::List(choices) => {
            let mut flags = 0;
            for item in choices.items() {
                let ast::ListItem::Value(item) = item else {
                    return None;
                };
                let ast::Expr::DotEnum(choice) = structure::ungroup(item)? else {
                    return None;
                };
                let flag = AnchorSizeKeyword::from_name(choice.member()?.text())?.flags();
                if flag == 0 || flags & flag != 0 || choice.arguments().next().is_some() {
                    return None;
                }
                flags |= flag;
            }
            (flags != 0).then_some(flags)
        }
        _ => None,
    }
}
