//! Standard scalar, paint, and track constructors.

use super::*;

impl Checker<'_> {
    pub(super) fn prelude(
        &mut self,
        site: Site,
        env: &Env,
        syntax: &SyntaxNode,
        n: &str,
        args: Vec<ast::Arg>,
        want: Option<Ty>,
    ) -> Option<Expr> {
        if matches!(n, "find_key" | "contains") {
            return self.bounded_lookup(site, env, syntax, n, &args, want);
        }
        if matches!(n, "fit_content" | "minmax" | "repeat") {
            return self.track_constructor(site, env, syntax, n, &args);
        }
        if matches!(
            n,
            "key_chord_caption" | "key_chord_aria" | "key_chord_spoken"
        ) {
            return self.key_chord_call(site, env, syntax, n, &args);
        }
        let hints: &[Ty] = match n {
            "clamp" if matches!(want, Some(TY_LENGTH_ID | TY_SIZE_SPEC_ID)) => {
                &[TY_SIZE_SPEC_ID; 3]
            }
            "ratio" | "fr" | "pct" | "flex_fit" => &[TY_NUMBER_ID],
            "linear_rgba" | "srgba" => &[TY_NUMBER_ID; 4],
            "oklch" => &[TY_NUMBER_ID; 2],
            "with_alpha" => &[TY_COLOR_ID, TY_NUMBER_ID],
            "mix_color" => &[TY_COLOR_ID, TY_COLOR_ID, TY_NUMBER_ID],
            _ => &[],
        };
        let gradient = match n {
            "linear_gradient" => Some(&["angle", "stops"][..]),
            "radial_gradient" => Some(&["stops", "center"][..]),
            "conic_gradient" => Some(&["stops", "from", "center"][..]),
            _ => None,
        };
        let mut values = if let Some(parameters) = gradient {
            self.gradient_arguments(site, env, syntax, parameters, &args)?
        } else {
            self.scalar_arguments(site, env, syntax, &args, hints)?
        };
        let first = values.first();
        let inner_first = first.map(|v| self.checked.types.secret_inner(v.ty).unwrap_or(v.ty));
        let tainted = values
            .iter()
            .any(|v| self.checked.types.taint(v.ty) != Taint::Public);
        let (ty, opcode, mode, count) = match n {
            "ratio" => (TY_RATIO_ID, OP_PURE_ARITH, ARITH_RATIO, 1..=1),
            "abs" => (inner_first?, OP_PURE_ARITH, ARITH_ABS, 1..=1),
            "round" => (
                rounded_type(inner_first?),
                OP_PURE_ARITH,
                ARITH_ROUND,
                1..=1,
            ),
            "floor" => (
                rounded_type(inner_first?),
                OP_PURE_ARITH,
                ARITH_FLOOR,
                1..=1,
            ),
            "ceil" => (rounded_type(inner_first?), OP_PURE_ARITH, ARITH_CEIL, 1..=1),
            "min" => (self.clamp_type(&values)?, OP_PURE_ARITH, ARITH_MIN, 2..=2),
            "max" => (self.clamp_type(&values)?, OP_PURE_ARITH, ARITH_MAX, 2..=2),
            "sin" => (TY_NUMBER_ID, OP_PURE_ARITH, ARITH_SIN, 1..=1),
            "cos" => (TY_NUMBER_ID, OP_PURE_ARITH, ARITH_COS, 1..=1),
            "atan2" => (TY_ANGLE_ID, OP_PURE_ARITH, ARITH_ATAN2, 2..=2),
            "lerp" => (
                interpolation_type(inner_first?),
                OP_PURE_ARITH,
                ARITH_LERP,
                3..=3,
            ),
            "inverse_lerp" => (TY_NUMBER_ID, OP_PURE_ARITH, ARITH_INVERSE_LERP, 3..=3),
            "remap" => (
                interpolation_type(
                    values
                        .get(3)
                        .map(|v| self.checked.types.secret_inner(v.ty).unwrap_or(v.ty))?,
                ),
                OP_PURE_ARITH,
                ARITH_REMAP,
                5..=5,
            ),
            "clamp"
                if want == Some(TY_SIZE_SPEC_ID)
                    || values.iter().any(|v| v.ty == TY_SIZE_SPEC_ID) =>
            {
                (TY_SIZE_SPEC_ID, OP_CONSTRUCT_SIZE, 0, 3..=3)
            }
            "clamp" => (self.clamp_type(&values)?, OP_PURE_CLAMP, 0, 3..=3),
            "fr" if want == Some(TY_TRACK_SIZE_ID) => {
                (TY_TRACK_SIZE_ID, OP_CONSTRUCT_SIZE, SIZE_TRACK_FR, 1..=1)
            }
            "fr" => (TY_SIZE_SPEC_ID, OP_CONSTRUCT_SIZE, SIZE_FR, 1..=1),
            "flex_fit" => (TY_SIZE_SPEC_ID, OP_CONSTRUCT_SIZE, SIZE_FLEX_FIT, 1..=1),
            "pct" => (TY_LENGTH_ID, OP_PURE_ARITH, ARITH_PCT, 1..=1),
            "linear_rgba" => (TY_COLOR_ID, OP_PURE_COLOR_OP, COLOR_LINEAR_RGBA, 4..=4),
            "srgba" => (TY_COLOR_ID, OP_PURE_COLOR_OP, COLOR_SRGBA, 4..=4),
            "oklch" => (TY_COLOR_ID, OP_PURE_COLOR_OP, COLOR_OKLCH, 3..=3),
            "with_alpha" => (TY_COLOR_ID, OP_PURE_COLOR_OP, COLOR_WITH_ALPHA, 2..=2),
            "mix_color" => (TY_COLOR_ID, OP_PURE_COLOR_OP, COLOR_MIX, 3..=3),
            "linear_gradient" => (TY_GRADIENT_ID, OP_BUILD_GRADIENT, GRADIENT_LINEAR, 2..=2),
            "radial_gradient" => (TY_GRADIENT_ID, OP_BUILD_GRADIENT, GRADIENT_RADIAL, 1..=2),
            "conic_gradient" => (TY_GRADIENT_ID, OP_BUILD_GRADIENT, GRADIENT_CONIC, 1..=3),
            "len" => {
                if inner_first
                    .and_then(|ty| self.checked.types.list_elem(ty).filter(|_| !optional(ty)))
                    .is_none()
                    || first.is_some_and(|v| optional(v.ty))
                {
                    self.error(site, syntax, "E205", "len requires a non-null list");
                    return None;
                }
                (TY_INT_ID, OP_LIST_LEN, 0, 1..=1)
            }
            _ => {
                self.error(site, syntax, "E202", format!("unknown function `{n}`"));
                return None;
            }
        };
        if !count.contains(&values.len()) {
            self.error(
                site,
                syntax,
                "E205",
                format!("invalid argument count for `{n}`"),
            );
            return None;
        }
        if n == "abs" && !inner_first.is_some_and(|ty| ordinary_numeric(ty) || dimensional(ty)) {
            self.error(
                site,
                syntax,
                "E205",
                "abs requires a non-null numeric value",
            );
            return None;
        }
        if matches!(
            opcode,
            OP_BUILD_GRADIENT | OP_CONSTRUCT_SIZE | OP_PURE_COLOR_OP
        ) && tainted
        {
            self.error(
                site,
                syntax,
                "E501",
                "secret input is forbidden in layout and paint constructors. Use a public value or a constant so size and paint cannot reveal information about the secret.",
            );
            return None;
        }
        if n == "ratio"
            && first
                .and_then(unpack_number)
                .is_some_and(|n| !(0.0..=1.0).contains(&n))
        {
            self.error(
                site,
                syntax,
                "E205",
                "constant ratio argument must be in 0..=1",
            );
        }
        if n == "clamp"
            && let [min, _, max] = values.as_slice()
            && reversed_bounds(min, max)
        {
            self.error(
                site,
                syntax,
                "E215",
                "clamp expects minimum, value, maximum",
            );
        }
        if ty == TY_NUMBER_ID || matches!(n, "atan2" | "lerp" | "remap" | "oklch") {
            for (arg, value) in args.iter().zip(&values) {
                self.check_int_promotion(site, arg.syntax(), value);
            }
        }
        let secret = if opcode == OP_LIST_LEN {
            first.is_some_and(|v| self.checked.types.taint(v.ty) == Taint::OuterSecret)
        } else {
            tainted
        };
        if n == "clamp" && ty == TY_SIZE_SPEC_ID {
            let analysis = self.static_values();
            if values
                .iter()
                .any(|value| analysis.contains_size_clamp(value))
            {
                self.error(
                    site,
                    syntax,
                    "E611",
                    "a Size clamp cannot contain a nested Size clamp",
                );
                return None;
            }
            values = values
                .into_iter()
                .map(|value| self.assign(site, syntax, value, TY_SIZE_SPEC_ID))
                .collect::<Option<Vec<_>>>()?;
        }
        let ty = if secret {
            let result = self.checked.types.lift(ty);
            self.type_result(result, site, syntax)?
        } else {
            ty
        };
        match mode {
            COLOR_LINEAR_RGBA | COLOR_SRGBA if opcode == OP_PURE_COLOR_OP => {
                let alpha = values.pop()?;
                let rgb = self.composite(site, syntax, NominalTypeKind::Tuple, values)?;
                values = vec![rgb, alpha];
            }
            ARITH_LERP | ARITH_INVERSE_LERP if opcode == OP_PURE_ARITH => {
                let sample = values.pop()?;
                let range = self.composite(site, syntax, NominalTypeKind::Tuple, values)?;
                values = vec![range, sample];
            }
            ARITH_REMAP if opcode == OP_PURE_ARITH => {
                values = vec![self.composite(site, syntax, NominalTypeKind::Tuple, values)?];
            }
            _ => {}
        }
        Some(tokens::fold(apply(ty, opcode, mode, values)))
    }

    fn bounded_lookup(
        &mut self,
        site: Site,
        env: &Env,
        syntax: &SyntaxNode,
        name: &str,
        args: &[ast::Arg],
        want: Option<Ty>,
    ) -> Option<Expr> {
        if site.static_only() || self.mod_site(site) {
            self.error(
                site,
                syntax,
                "E610",
                format!("{name} requires an App component"),
            );
            return None;
        }
        let positional = args.iter().all(|arg| arg.key().is_none());
        let (list_arg, selector, target) = match (name, args) {
            ("contains", [list, target]) if positional => (list, None, target),
            ("find_key", [list, selector, target]) if positional => (list, Some(selector), target),
            _ => {
                self.error(
                    site,
                    syntax,
                    "E205",
                    format!("invalid arguments for {name}"),
                );
                return None;
            }
        };

        let list_syntax = structure::ungroup(list_arg.value()?)?;
        let (list_hint, target_value) = if matches!(&list_syntax, ast::Expr::List(list) if list.items().next().is_none())
        {
            let (element, value) = if selector.is_some() {
                (want.map(base), None)
            } else {
                let value = self.expr(site, env, target.value()?, None)?;
                if !self.valid_lookup_key(site, target.syntax(), value.ty) {
                    return None;
                }
                (Some(value.ty), Some(value))
            };
            let hint = if let Some(element) = element {
                let ty = self.checked.types.list(element);
                Some(self.type_result(ty, site, list_arg.syntax())?)
            } else {
                None
            };
            (hint, value)
        } else {
            (None, None)
        };
        let list = self.expr(site, env, list_syntax, list_hint)?;
        if !self.public(site, list_arg.syntax(), &list, "bounded lookup", false) {
            return None;
        }
        let Some(element) = self
            .checked
            .types
            .get(list.ty)
            .filter(|ty| !optional(list.ty) && ty.kind == NominalTypeKind::List)
            .and_then(|ty| ty.members.first().map(|(_, element)| *element))
        else {
            self.error(
                site,
                list_arg.syntax(),
                "E205",
                "bounded lookup requires a non-null list",
            );
            return None;
        };
        let (result, mode, key_ty) = if let Some(selector) = selector {
            let (ordinal, ty) = self.lookup_field(site, selector, element)?;
            (nullable(element), ordinal, ty)
        } else {
            (TY_BOOL_ID, LOOKUP_CONTAINS, element)
        };
        if !self.valid_lookup_key(site, selector.unwrap_or(list_arg).syntax(), key_ty) {
            return None;
        }
        let value = match target_value {
            Some(value) => value,
            None => {
                self.contextual_expr(site, env, target.value()?, Some(ExprHint::Type(key_ty)))?
            }
        };
        if !self.public(site, target.syntax(), &value, "a bounded lookup key", true) {
            return None;
        }
        if value.ty != key_ty {
            self.error(
                site,
                target.syntax(),
                "E205",
                "lookup key must match the list key type",
            );
            return None;
        }
        Some(apply(result, OP_BOUNDED_LOOKUP, mode, vec![list, value]))
    }

    fn lookup_field(&mut self, site: Site, selector: &ast::Arg, element: Ty) -> Option<(u16, Ty)> {
        if self.checked.types.secret_inner(element).is_some() {
            self.error(
                site,
                selector.syntax(),
                "E501",
                "find_key cannot inspect a secret record",
            );
            return None;
        }
        if optional(element)
            || !self
                .checked
                .types
                .get(element)
                .is_some_and(|ty| ty.kind == NominalTypeKind::Struct)
        {
            self.error(
                site,
                selector.syntax(),
                "E205",
                "find_key requires non-null record elements",
            );
            return None;
        }
        if let ast::Expr::DotEnum(dot) = structure::ungroup(selector.value()?)?
            && !dot
                .syntax()
                .children_with_tokens()
                .any(|part| part.kind() == K::LParen)
            && let Some(field) = dot.member()
        {
            if let Some(slot) = self.checked.types.field(element, field.text()) {
                return Some(slot);
            }
            self.error(
                site,
                selector.syntax(),
                "E205",
                format!("unknown lookup field .{}", field.text()),
            );
        } else {
            self.error(
                site,
                selector.syntax(),
                "E205",
                "find_key expects a .field selector",
            );
        }
        None
    }

    fn valid_lookup_key(&mut self, site: Site, syntax: &SyntaxNode, ty: Ty) -> bool {
        if self.checked.types.taint(ty) != Taint::Public {
            self.error(site, syntax, "E501", "a bounded lookup key must be public");
            return false;
        }
        let discrete = matches!(ty, TY_INT_ID | TY_U64_ID | TY_STRING_ID)
            || (!optional(ty)
                && self.checked.types.get(ty).is_some_and(|nominal| {
                    nominal.kind == NominalTypeKind::Enum
                        && !nominal.members.is_empty()
                        && nominal.units.len() == nominal.members.len()
                }));
        if !discrete {
            self.error(
                site,
                syntax,
                "E205",
                "a bounded lookup key must be a non-null Int, u64, String, or unit enum",
            );
        }
        discrete
    }

    fn key_chord_call(
        &mut self,
        site: Site,
        env: &Env,
        syntax: &SyntaxNode,
        name: &str,
        args: &[ast::Arg],
    ) -> Option<Expr> {
        if !site.host_allowed() {
            self.error(
                site,
                syntax,
                self.static_error(site),
                "shortcut formatting requires a live component",
            );
            return None;
        }
        let spoken = name == "key_chord_spoken";
        let count = if spoken { 4 } else { 2 };
        if args.len() != count || args.iter().any(|arg| arg.key().is_some()) {
            self.error(
                site,
                syntax,
                "E205",
                format!("`{name}` requires {count} positional arguments"),
            );
            return None;
        }
        let mut types = vec![TY_STRING_ID, TY_BOOL_ID];
        if spoken {
            let pair = self.checked.types.tuple([TY_STRING_ID; 2]);
            let pair = self.type_result(pair, site, syntax)?;
            let labels = self.checked.types.list(pair);
            types.extend([TY_STRING_ID, self.type_result(labels, site, syntax)?]);
        }
        let mut values = Vec::new();
        for (arg, ty) in args.iter().zip(types) {
            let value = self.expr(site, env, arg.value()?, Some(ty))?;
            if !self.public(site, arg.syntax(), &value, "shortcut formatting", false) {
                return None;
            }
            values.push(value);
        }
        if spoken {
            let locale = values.split_off(2);
            values.push(self.composite(site, syntax, NominalTypeKind::Tuple, locale)?);
        }
        let mode = if name == "key_chord_aria" {
            KEY_CHORD_ARIA
        } else {
            KEY_CHORD_CAPTION
        };
        Some(apply(
            TY_STRING_ID | NULLABLE_TYPE_BIT,
            OP_KEY_CHORD,
            mode,
            values,
        ))
    }

    fn scalar_arguments(
        &mut self,
        site: Site,
        env: &Env,
        syntax: &SyntaxNode,
        args: &[ast::Arg],
        hints: &[Ty],
    ) -> Option<Vec<Expr>> {
        args.iter()
            .enumerate()
            .map(|(i, arg)| {
                let ast = arg.value()?;
                let hint = hints.get(i).copied();
                if hint == Some(TY_SIZE_SPEC_ID) {
                    // A nested all-Length clamp stays Length.
                    self.contextual_expr(site, env, ast, Some(ExprHint::ClampOperand))
                } else if let Some(ty) =
                    hint.filter(|_| !matches!(ast, ast::Expr::Literal(_) | ast::Expr::DotEnum(_)))
                {
                    let val = self.expr(site, env, ast, None)?;
                    if self.checked.types.taint(val.ty) == Taint::Public {
                        self.assign(site, syntax, val, ty)
                    } else {
                        Some(val)
                    }
                } else {
                    self.expr(site, env, ast, hint)
                }
            })
            .collect()
    }

    fn gradient_arguments(
        &mut self,
        site: Site,
        env: &Env,
        syntax: &SyntaxNode,
        parameters: &[&str],
        args: &[ast::Arg],
    ) -> Option<Vec<Expr>> {
        let mut bound = vec![None; parameters.len()];
        for arg in args {
            let ast = structure::ungroup(arg.value()?)?;
            let named = arg.key().map(|name| key(&name));
            let position = if let Some(name) = &named {
                parameters.iter().position(|parameter| *parameter == name)
            } else if parameters == ["stops", "from", "center"]
                && matches!(ast, ast::Expr::Tuple(_))
            {
                Some(2)
            } else {
                bound.iter().position(Option::is_none)
            };
            let Some(position) = position.filter(|&index| bound[index].is_none()) else {
                self.error(
                    site,
                    arg.syntax(),
                    "E205",
                    "unknown or duplicate gradient argument",
                );
                return None;
            };
            bound[position] = Some((ast, named.is_some()));
        }
        let mut values = Vec::with_capacity(args.len());
        for (&parameter, arg) in parameters.iter().zip(bound) {
            let Some((ast, named)) = arg else {
                if matches!(parameter, "angle" | "stops") {
                    self.error(site, syntax, "E205", "missing required gradient argument");
                    return None;
                }
                continue;
            };
            let ty = match parameter {
                "stops" => {
                    let stop = self.checked.types.tuple([TY_COLOR_ID, TY_RATIO_ID]);
                    let stop = self.type_result(stop, site, syntax)?;
                    let list = self.checked.types.list(stop);
                    Some(self.type_result(list, site, syntax)?)
                }
                "center" => {
                    let center = self.checked.types.tuple([TY_RATIO_ID, TY_RATIO_ID]);
                    Some(self.type_result(center, site, syntax)?)
                }
                "from" if !named && !matches!(ast, ast::Expr::Literal(_)) => None,
                _ => Some(TY_ANGLE_ID),
            };
            let value = self.expr(site, env, ast, ty)?;
            if parameter == "stops"
                && let ExprKind::Composite { slots } = &value.kind
                && !(2..=8).contains(&slots.len())
            {
                self.error(site, syntax, "E205", "a gradient requires 2 to 8 stops");
                return None;
            }
            values.push(value);
        }
        Some(values)
    }

    pub(in crate::typecheck) fn validate_auto_repeats(
        &mut self,
        site: Site,
        syntax: &SyntaxNode,
        properties: crate::typecheck::nodes::NodeProperties,
        list: &Expr,
    ) {
        let analysis = self.static_values();
        let invalid = analysis.origins(list).flatten().any(|list| {
            let ExprKind::Composite { slots } = &list.kind else {
                return false;
            };
            slots.iter().any(|(_, value)| {
                analysis.origins(value).flatten().any(|track| {
                    let ExprKind::Apply {
                        opcode: OP_CONSTRUCT_SIZE,
                        mode: SIZE_AUTO_FILL | SIZE_AUTO_FIT,
                        args,
                    } = &track.kind
                    else {
                        return false;
                    };
                    args.iter().any(|track| {
                        !analysis.valid_repeat_track(track, properties.requires_fixed_repeat)
                    })
                })
            })
        });
        if invalid {
            let bound = if properties.requires_fixed_repeat {
                "a positive fixed bound"
            } else {
                "a positive fixed bound or an intrinsic track"
            };
            self.error(
                site,
                syntax,
                "E205",
                format!("automatic repetition requires {bound}"),
            );
        }
    }

    fn track_constructor(
        &mut self,
        site: Site,
        env: &Env,
        syntax: &SyntaxNode,
        name: &str,
        args: &[ast::Arg],
    ) -> Option<Expr> {
        let (mode, types): (_, &[Ty]) = match name {
            "fit_content" => (SIZE_FIT_CONTENT, &[TY_LENGTH_ID]),
            "minmax" => (SIZE_MINMAX, &[TY_TRACK_SIZE_ID; 2]),
            "repeat" => (SIZE_REPEAT, &[TY_INT_ID, TY_TRACK_SIZE_ID]),
            _ => return None,
        };
        if args.len() != types.len() {
            self.error(
                site,
                syntax,
                "E205",
                format!("invalid argument count for `{name}`"),
            );
            return None;
        }
        if mode == SIZE_REPEAT
            && let [count, track] = args
            && let ast::Expr::DotEnum(keyword) = structure::ungroup(count.value()?)?
        {
            use fret_loader::schema::AutoRepeatKeyword;
            let mode = match AutoRepeatKeyword::from_name(keyword.member()?.text()) {
                Some(AutoRepeatKeyword::AutoFill) => SIZE_AUTO_FILL,
                Some(AutoRepeatKeyword::AutoFit) => SIZE_AUTO_FIT,
                None => {
                    self.error(
                        site,
                        syntax,
                        "E205",
                        "repeat expects .auto_fill, .auto_fit or a constant Int",
                    );
                    return None;
                }
            };
            let track = self.expr(site, env, track.value()?, Some(TY_TRACK_SIZE_ID))?;
            let analysis = self.static_values();
            if keyword.arguments().next().is_some()
                || analysis.has_auto_repeat(&track)
                || analysis.track_repeat_count(&track) != 1
            {
                self.error(
                    site,
                    syntax,
                    "E309",
                    "automatic repetition requires one track",
                );
                return None;
            }
            return Some(apply(
                TY_TRACK_SIZE_ID,
                OP_CONSTRUCT_SIZE,
                mode,
                vec![track],
            ));
        }
        let mut values = args
            .iter()
            .zip(types)
            .map(|(arg, &ty)| self.expr(site, env, arg.value()?, Some(ty)))
            .collect::<Option<Vec<_>>>()?;
        let analysis = self.static_values();
        match values.as_slice() {
            [length] if analysis.contains_percent_length(length) => {
                self.error(
                    site,
                    syntax,
                    "E205",
                    "fit_content requires a non-percent Length",
                );
                return None;
            }
            [min, max] if mode == SIZE_MINMAX => {
                for (index, value, allow_fraction, expected) in [
                    (0, min, false, "Length or .fit"),
                    (1, max, true, "Length, .fit or a fraction"),
                ] {
                    if !track_breadth(value, allow_fraction) {
                        self.error(
                            site,
                            args.get(index)?.syntax(),
                            "E205",
                            format!("minmax bound requires {expected}"),
                        );
                        return None;
                    }
                }
            }
            [count, track] => {
                let Some(count) = analysis.scalar(count).map(|n| n as i64) else {
                    self.error(site, syntax, "E205", "repeat requires a constant Int count");
                    return None;
                };
                if !(1..=MAX_GRID_TRACKS as i64).contains(&count)
                    || analysis.has_auto_repeat(track)
                    || count as usize * analysis.track_repeat_count(track) > MAX_GRID_TRACKS
                {
                    self.error(site, syntax, "E309", "repeat must expand to 1..=64 tracks");
                    return None;
                }
                values[0] = constant(TY_INT_ID, count as u64);
            }
            _ => {}
        }
        Some(apply(TY_TRACK_SIZE_ID, OP_CONSTRUCT_SIZE, mode, values))
    }

    fn clamp_type(&self, values: &[Expr]) -> Option<Ty> {
        let mut types = values.iter().map(|value| {
            self.checked
                .types
                .secret_inner(value.ty)
                .unwrap_or(value.ty)
        });
        let first = types.next()?;
        Some(
            if ordinary_numeric(first) && types.any(|ty| ordinary_numeric(ty) && ty != first) {
                TY_NUMBER_ID
            } else {
                first
            },
        )
    }
}

impl<'a> StaticValues<'a> {
    // Dynamic lengths are checked again after projection by the layout engine.
    fn valid_repeat_track(&self, track: &'a Expr, fixed_only: bool) -> bool {
        self.origins(track)
            .flatten()
            .all(|track| match &track.kind {
                ExprKind::Apply {
                    opcode: OP_CONSTRUCT_SIZE,
                    mode: SIZE_FIT_CONTENT,
                    ..
                } => !fixed_only,
                ExprKind::Apply {
                    opcode: OP_CONSTRUCT_SIZE,
                    mode: SIZE_REPEAT,
                    args,
                } => args
                    .last()
                    .is_some_and(|track| self.valid_repeat_track(track, fixed_only)),
                ExprKind::Apply {
                    opcode: OP_CONSTRUCT_SIZE,
                    mode: SIZE_MINMAX,
                    args,
                } => {
                    args.iter()
                        .any(|bound| self.valid_repeat_track(bound, true))
                        || !fixed_only && args.iter().all(is_fit_track)
                }
                ExprKind::Apply {
                    opcode: OP_CONSTRUCT_SIZE,
                    mode: SIZE_TRACK_FR,
                    ..
                } => false,
                ExprKind::Constant(Constant::Bits(bits)) => {
                    let (tag, raw) = length_parts(*bits);
                    match tag {
                        1 => !fixed_only,
                        SIZE_TAG_FR => false,
                        _ => f32::from_bits(raw) > 0.,
                    }
                }
                _ => true,
            })
    }

    pub(super) fn has_auto_repeat(&self, track: &'a Expr) -> bool {
        self.origins(track).flatten().any(|track| {
            matches!(
                track.kind,
                ExprKind::Apply {
                    opcode: OP_CONSTRUCT_SIZE,
                    mode: SIZE_AUTO_FILL | SIZE_AUTO_FIT,
                    ..
                }
            )
        })
    }

    pub(super) fn track_repeat_count(&self, track: &'a Expr) -> usize {
        self.origins(track)
            .flatten()
            .map(|track| {
                if let ExprKind::Apply {
                    opcode: OP_CONSTRUCT_SIZE,
                    mode: SIZE_REPEAT,
                    args,
                } = &track.kind
                    && let [count, track] = args.as_slice()
                    && let Some(count) = self.scalar(count)
                {
                    return (count as usize).saturating_mul(self.track_repeat_count(track));
                }
                1
            })
            .max()
            .unwrap_or(1)
    }

    fn contains_size_clamp(&self, value: &'a Expr) -> bool {
        self.origins(value).flatten().any(|value| {
            value.size_clamp().is_some()
                || matches!(&value.kind, ExprKind::Apply { opcode: OP_PURE_ARITH, mode: ARITH_MIN | ARITH_MAX, args }
                    if base(value.ty) == TY_SIZE_SPEC_ID && args.iter().any(|arg| self.contains_size_clamp(arg)))
        })
    }
}

fn is_fit_track(value: &Expr) -> bool {
    matches!(value.kind, ExprKind::Constant(Constant::Bits(bits)) if length_parts(bits).0 == 1)
}

fn track_breadth(value: &Expr, allow_fraction: bool) -> bool {
    match &value.kind {
        ExprKind::Constant(Constant::Bits(bits)) => {
            let tag = length_parts(*bits).0;
            matches!(
                tag,
                1 | LEN_TAG_PX
                    | LEN_TAG_DP
                    | LEN_TAG_REM
                    | LENGTH_PERCENT
                    | LEN_TAG_VW
                    | LEN_TAG_VH
                    | LEN_TAG_VMIN
                    | LEN_TAG_VMAX
            ) || allow_fraction && tag == SIZE_TAG_FR
        }
        ExprKind::Unary {
            opcode: OP_PURE_ARITH,
            mode: ARITH_LENGTH_TO_TRACK,
            ..
        } => true,
        ExprKind::Apply {
            opcode: OP_CONSTRUCT_SIZE,
            mode: SIZE_TRACK_FR,
            ..
        } => allow_fraction,
        ExprKind::Branch { yes, no, .. } => {
            track_breadth(yes, allow_fraction) && track_breadth(no, allow_fraction)
        }
        _ => false,
    }
}

fn reversed_bounds(min: &Expr, max: &Expr) -> bool {
    if min.ty == TY_INT_ID && max.ty == TY_INT_ID {
        return scalar(min)
            .zip(scalar(max))
            .is_some_and(|(a, b)| (a as i64) > b as i64);
    }
    if let (Some(min), Some(max)) = (unpack_number(min), unpack_number(max)) {
        return min > max;
    }
    if !matches!(min.ty, TY_LENGTH_ID | TY_SIZE_SPEC_ID) || min.ty != max.ty {
        return false;
    }
    let (Some(min), Some(max)) = (scalar(min), scalar(max)) else {
        return false;
    };
    let (min_unit, min_value) = length_parts(min);
    let (max_unit, max_value) = length_parts(max);
    matches!(
        min_unit,
        LEN_TAG_PX
            | LEN_TAG_DP
            | LEN_TAG_REM
            | LENGTH_PERCENT
            | LEN_TAG_VW
            | LEN_TAG_VH
            | LEN_TAG_VMIN
            | LEN_TAG_VMAX
    ) && min_unit == max_unit
        && f32::from_bits(min_value) > f32::from_bits(max_value)
}

fn rounded_type(ty: Ty) -> Ty {
    if ty == TY_INT_ID { ty } else { TY_NUMBER_ID }
}

fn interpolation_type(ty: Ty) -> Ty {
    if dimensional(ty) { ty } else { TY_NUMBER_ID }
}
