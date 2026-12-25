//! Typecheck directive arguments and emit their runtime bindings.

use fret_loader::schema::*;

use super::*;
use crate::emit::dag::ARITH_PCT;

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

impl Checker<'_> {
    pub(super) fn check_flip_conflicts(&mut self, site: Site, node: &ast::Node) {
        use fret_syntax::BuiltinDirective::Flip;
        let mut roots = vec![(site.module, node.clone())];
        let mut module = site.module;
        let mut visited = BTreeSet::new();
        while let Some(tag) = roots.last().and_then(|(_, node)| node.name()) {
            let Some(symbol) = self.program.resolve(module, &name(&tag)) else {
                break;
            };
            let location = (symbol.module, symbol.node.range().start);
            if !visited.insert(location) {
                break;
            }
            let Some(root) = self.checked.structure.verified_roots.get(&location) else {
                break;
            };
            module = symbol.module;
            roots.push((module, root.clone()));
        }
        let directives: Vec<_> = roots
            .iter()
            .flat_map(|(_, root)| structure::node_directives(root))
            .collect();
        let mut flips = directives
            .iter()
            .filter(|directive| directive.builtin() == Some(Flip));
        let Some(_) = flips.next() else { return };
        if flips.next().is_some() {
            self.error(
                site,
                node.syntax(),
                "E205",
                "a node can have only one @flip attachment",
            );
        }
        let conflict = roots.iter().any(|(module, root)| {
            let conflicts = |expr| {
                let symbol = match structure::ungroup(expr)? {
                    ast::Expr::Name(value) => value.name()?,
                    ast::Expr::Call(value) => value.name()?,
                    _ => return None,
                };
                let skin = self.program.resolve(*module, &name(&symbol))?;
                Some(
                    self.checked
                        .structure
                        .conflicting_skins
                        .contains(&(skin.module, skin.node.range().start)),
                )
            };
            structure::actual(root, "skin")
                .and_then(structure::ungroup)
                .is_some_and(|expr| match expr {
                    ast::Expr::List(list) => list.items().any(|item| match item {
                        ast::ListItem::Value(expr) => conflicts(expr) == Some(true),
                        ast::ListItem::Spread(_) => false,
                    }),
                    expr => conflicts(expr) == Some(true),
                })
                || root
                    .syntax()
                    .descendants()
                    .filter_map(ast::DirectiveAttachment::cast)
                    .any(|directive| {
                        structure::flip_conflict(&directive)
                            && directive
                                .syntax()
                                .ancestors()
                                .find(|item| item.kind() == K::Node)
                                .is_some_and(|parent| parent.range() == root.syntax().range())
                    })
        });
        if conflict {
            self.error(
                site,
                node.syntax(),
                "E212",
                "@flip conflicts with enter, exit, keep, or infinite animation on this node; for popLayout reflow put @flip on an outer wrapper and @animation(phase: .enter/.exit) on an inner child",
            );
        }
        let choreographed = roots.iter().any(|(_, root)| {
            let Some(target) = root.reference().and_then(|reference| reference.name()) else {
                return false;
            };
            let Some(owner) = root
                .syntax()
                .ancestors()
                .find(|parent| parent.kind() == K::Component)
            else {
                return false;
            };
            owner
                .descendants()
                .filter_map(ast::MotionTarget::cast)
                .any(|motion| {
                    motion
                        .reference()
                        .and_then(|reference| reference.name())
                        .is_some_and(|name| name.text() == target.text())
                })
        });
        if choreographed {
            self.error(
                site,
                node.syntax(),
                "E212",
                "@flip conflicts with choreography on this node",
            );
        }
    }

    pub(super) fn directive(
        &mut self,
        site: Site,
        env: &Env,
        directive: &ast::DirectiveAttachment,
    ) -> Option<()> {
        let payload = directive.payload()?;
        let d = directive.key().map(|k| key(&k)).unwrap_or_default();
        if d == "scroll_scope" {
            self.emit_value(
                site,
                payload.syntax(),
                "@scroll_scope:",
                constant(TY_BOOL_ID, 1),
                None,
            );
            return Some(());
        }
        let schema = AuthoringSchema::directive(&d);
        if d == "flip" && (self.mod_site(site) || site.scope != Scope::Component) {
            self.error(
                site,
                directive.syntax(),
                "E505",
                "@flip requires a first-party node attachment",
            );
            return None;
        }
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
                    let value = self.expr(site.with_scroll(), env, ast, None)?;
                    if !self.public(site, a.syntax(), &value, "material params", true) {
                        return None;
                    }
                    params = Some(value.ty);
                    if self.mod_site(site)
                        || self.role == PackageRole::Mod && site.scope == Scope::Skin
                    {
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
                ("flip", "key") => {
                    let value = self.expr(site, env, ast, Some(TY_STRING_ID))?;
                    if !self.public(site, a.syntax(), &value, "@flip key", true) {
                        return None;
                    }
                    let key = self
                        .static_values()
                        .known(&value, |origin| expr::text(origin).map(str::to_owned));
                    match key.filter(|key| !key.is_empty()) {
                        Some(key) => Some(string_expr(key)),
                        None => {
                            self.error(
                                site,
                                a.syntax(),
                                "E205",
                                "@flip key requires a non-empty public constant String",
                            );
                            None
                        }
                    }
                }
                ("flip", "duration") => {
                    let value = self.property(site, env, &k, ast, Some(TY_DURATION_ID), true)?;
                    let static_values = self.static_values();
                    let valid = |bits| {
                        (0.0..=f64::from(ROM_FLIP_MAX_DURATION_MS)).contains(&f64::from_bits(bits))
                    };
                    let invalid = static_values.origins(&value).flatten().any(|origin| {
                        static_values
                            .scalar_origin(origin)
                            .is_some_and(|bits| !valid(bits))
                    });
                    let bits = static_values.scalar(&value);
                    if invalid {
                        self.error(
                            site,
                            a.syntax(),
                            "E205",
                            "@flip duration requires a finite Duration in 0ms..=60000ms",
                        );
                        None
                    } else {
                        Some(bits.map_or(value, |bits| constant(TY_DURATION_ID, bits)))
                    }
                }
                ("animation" | "transition" | "flip", "curve") => {
                    let syntax = ast.syntax().clone();
                    let keyword = structure::dot(&ast).is_some();
                    let mut value = self.property(site, env, &k, ast, None, true)?;
                    let mut slots = Vec::new();
                    let mut check = |part: &mut Expr| {
                        let bits = self.static_values().scalar(part);
                        if let Some(bits) = bits {
                            *part = constant(part.ty, bits);
                        }
                        slots.push((part.ty, bits));
                    };
                    if let ExprKind::Composite { slots } = &mut value.kind {
                        for (_, part) in slots {
                            check(part);
                        }
                    } else {
                        check(&mut value);
                    }
                    if keyword && valid_motion_curve(&slots) {
                        Some(value)
                    } else {
                        self.error(
                            site,
                            &syntax,
                            "E205",
                            "invalid motion curve or curve arguments",
                        );
                        None
                    }
                }
                (directive, key)
                    if let Some(argument) = schema
                        .and_then(|schema| schema.argument(key))
                        .filter(|argument| {
                            !argument.keywords.is_empty() && !argument.keyword_list
                        }) =>
                {
                    self.directive_keyword(site, ast, directive, argument)
                }
                ("anchor_to", "gap" | "cross_offset" | "margin") => {
                    let syntax = ast.syntax().clone();
                    self.expr(site, env, ast, Some(TY_LENGTH_ID))
                        .filter(|value| self.public(site, &syntax, value, &k, true))
                }
                ("anchor_to", "limit_shift") => {
                    self.property(site, env, &k, ast, Some(TY_BOOL_ID), true)
                }
                ("anchor_to", "size") => match anchor_size(ast.clone()) {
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
                },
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
        argument: &DirectiveArgument,
    ) -> Option<Expr> {
        let node = ast.syntax().clone();
        let key = argument.name;
        if let ast::Expr::DotEnum(choice) = structure::ungroup(ast)?
            && choice.arguments().next().is_none()
            && let Some(member) = choice.member()
        {
            let name = member.text();
            if argument.keywords.contains(&name) || argument.aliases.contains(&name) {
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
        let expected = argument
            .keywords
            .iter()
            .chain(argument.aliases)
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
        let host = action.host_key()?;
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
                    AuthoringSchema::directive("shortcut")?.argument("route")?,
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
                if choice.arguments().next().is_some() {
                    return None;
                }
                flags = AnchorSizeKeyword::from_name(choice.member()?.text())?.combine(flags)?;
            }
            (flags != 0).then_some(flags)
        }
        _ => None,
    }
}
