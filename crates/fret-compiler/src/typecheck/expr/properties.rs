//! Type hints and runtime value layouts for built-in properties.

use fret_loader::schema::{
    BorderStyleKeyword, border_edge_record, insets_record, scroll_bounce_record,
    split_scope_record, text_shadow_record,
};

use super::*;

const MAX_BOX_SHADOWS: usize = 4;
const SHADOW_FIELDS: [(&str, Ty); 6] = [
    ("blur", TY_LENGTH_ID),
    ("color", TY_COLOR_ID),
    ("inset", TY_BOOL_ID),
    ("offset_x", TY_LENGTH_ID),
    ("offset_y", TY_LENGTH_ID),
    ("spread", TY_LENGTH_ID),
];

#[derive(Clone, Copy)]
enum RecordLayout {
    Insets,
    TextShadow,
    DropShadow,
    SplitScope,
    Border,
}

impl RecordLayout {
    fn of(property: &str) -> Option<Self> {
        Some(match property {
            "pad" | "padding" | "margin" | "inset" | "hit_slop" => Self::Insets,
            "text_shadow" => Self::TextShadow,
            "drop_shadow" => Self::DropShadow,
            "split_scope" => Self::SplitScope,
            "border" | "border_start" | "border_end" | "border_top" | "border_bottom" => {
                Self::Border
            }
            _ => return None,
        })
    }

    fn input_fields(self) -> &'static [&'static str] {
        match self {
            Self::Insets => insets_record::ALL_FIELDS,
            Self::TextShadow => text_shadow_record::FIELDS,
            Self::DropShadow => text_shadow_record::FIELDS_4,
            Self::SplitScope => split_scope_record::FIELDS,
            Self::Border => border_edge_record::FIELDS,
        }
    }

    fn hint(self, field: &str) -> Option<Ty> {
        if !self.input_fields().contains(&field)
            || matches!(self, Self::SplitScope)
                && matches!(
                    field,
                    "min_ratio" | "max_ratio" | "tab_min_width" | "tolerance"
                )
        {
            return None;
        }
        Some(match (self, field) {
            (Self::Border, "color") => nullable(TY_COLOR_ID),
            (Self::Border, "style") => nullable(TY_U64_ID),
            (Self::Border, "width") => nullable(TY_LENGTH_ID),
            (Self::TextShadow | Self::DropShadow, "color") => TY_COLOR_ID,
            (Self::SplitScope, "ratio") => TY_RATIO_ID,
            _ => TY_LENGTH_ID,
        })
    }
}

impl Checker<'_> {
    pub(in crate::typecheck) fn ratio_scalar_expr(
        &mut self,
        site: Site,
        env: &Env,
        ast: ast::Expr,
        admits_null: bool,
    ) -> Option<Expr> {
        let ty = if admits_null {
            nullable(TY_NUMBER_ID)
        } else {
            TY_NUMBER_ID
        };
        self.contextual_expr(site, env, ast, Some(ExprHint::RatioScalar(ty)))
    }

    pub(in crate::typecheck) fn property_expr(
        &mut self,
        site: Site,
        env: &Env,
        n: &str,
        ast: ast::Expr,
        hint: Option<Ty>,
        restrict: bool,
    ) -> Option<Expr> {
        let node = ast.syntax().clone();
        let hint = if n == "clip_path" {
            let point = self.checked.types.tuple([TY_LENGTH_ID, TY_LENGTH_ID]);
            let point = self.type_result(point, site, &node)?;
            let polygon = self.checked.types.list(point);
            Some(nullable(self.type_result(polygon, site, &node)?))
        } else if n == "drop_shadow" {
            let fields = text_shadow_record::FIELDS_4
                .iter()
                .map(|&name| {
                    (
                        name.to_owned(),
                        if name == "color" {
                            TY_COLOR_ID
                        } else {
                            TY_LENGTH_ID
                        },
                    )
                })
                .collect();
            let record = self
                .checked
                .types
                .anonymous(NominalTypeKind::Struct, fields);
            Some(nullable(self.type_result(record, site, &node)?))
        } else if n == "view_box" {
            let rect = self.checked.types.tuple([TY_NUMBER_ID; 4]);
            Some(self.type_result(rect, site, &node)?)
        } else {
            hint.or_else(|| property_type(n))
        };
        // Check the taint of the assembled value as well as its leaves. This
        // includes composite style sinks such as transform and background image.
        let value = match (n, structure::ungroup(ast)?) {
            ("cols" | "rows", ast::Expr::Call(call))
                if call.name().is_some_and(|n| name(&n) == "repeat") =>
            {
                let track = self.expr(site, env, ast::Expr::Call(call), Some(TY_TRACK_SIZE_ID))?;
                self.slotted(site, &node, hint?, vec![track])?
            }
            (_, ast::Expr::Record(record)) if let Some(layout) = RecordLayout::of(n) => {
                self.property_record(site, env, &record, layout, restrict)?
            }
            ("box_shadow", ast) => self.shadow_expr(site, env, ast, restrict)?,
            ("scroll_bounce", ast) => {
                let ty = self.checked.types.anonymous(
                    NominalTypeKind::Struct,
                    scroll_bounce_record::FIELDS
                        .iter()
                        .map(|&(name, ty)| (name.to_owned(), ty))
                        .collect(),
                );
                let ty = self.type_result(ty, site, &node)?;
                self.contextual_expr(site, env, ast, Some(ExprHint::Type(ty)))?
            }
            (_, ast::Expr::Record(record)) => {
                let value = self.record(site, env, &record, hint, restrict)?;
                match hint {
                    Some(ty) => self.assign(site, &node, value, ty)?,
                    None => value,
                }
            }
            ("opacity" | "visible_ratio" | "radial_fill", ast) => self.contextual_expr(
                site,
                env,
                ast,
                Some(ExprHint::RatioScalar(hint.unwrap_or(TY_NUMBER_ID))),
            )?,
            ("pivot", ast::Expr::Tuple(tuple)) => {
                let values = tuple
                    .elements()
                    .map(|item| {
                        self.contextual_expr(
                            site,
                            env,
                            item,
                            Some(ExprHint::RatioScalar(TY_NUMBER_ID)),
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                if values.len() != 2 {
                    self.error(site, &node, "E205", "pivot requires two scalar coordinates");
                    return None;
                }
                self.composite(site, &node, NominalTypeKind::Tuple, values)?
            }
            ("fit_tolerance", ast) if literal_percent(&ast) => {
                self.expr(site, env, ast, Some(TY_LENGTH_ID))?
            }
            ("cursor", ast::Expr::Literal(literal)) => {
                let value = self.literal(site, &literal, None)?;
                if let Some(path) = text(&value)
                    && !nodes::builtin_property_keywords(n)?.contains(&path)
                {
                    self.asset(site, &node, path, TY_ASSET_CURSOR_ID)?
                } else {
                    value
                }
            }
            (_, ast) => self.expr(site, env, ast, hint)?,
        };
        self.lint_relation_type(site, &node, n, value.ty);
        if restrict && !self.public(site, &node, &value, n, true) {
            return None;
        }
        let value = if n == "scroll_bounce" && value.ty != TY_NULL_LITERAL {
            self.scroll_bounce(site, &node, value)?
        } else if n == "drop_shadow" && value.ty != TY_NULL_LITERAL {
            if base(value.ty) != base(hint?) {
                self.error(
                    site,
                    &node,
                    "E205",
                    "drop_shadow expects a record with Length offsets and blur, and a Color",
                );
                return None;
            }
            value
        } else {
            value
        };
        if n == "font_family"
            && let Some(family) = text(&value)
        {
            self.font(site, &node, family)?;
        }
        if n == "lang"
            && let Some(locale) = text(&value)
        {
            self.locale(site, &node, locale)?;
        }
        if matches!(n, "aspect_ratio" | "max_lines")
            && unpack_number(&value).is_some_and(|x| x <= 0.0)
        {
            self.error(
                site,
                &node,
                "E205",
                format!("{n} requires a positive number"),
            );
        }
        let integer_range = match n {
            "caret_blink_ms" => Some(0..=i64::from(u32::MAX)),
            "max_length" => Some(0..=i64::MAX),
            "min_lines" => Some(0..=64),
            _ => None,
        };
        if let Some(range) = integer_range
            && (value.ty & !NULLABLE_TYPE_BIT == TY_INT_ID)
            && scalar(&value).is_some_and(|bits| !range.contains(&(bits as i64)))
        {
            self.error(
                site,
                &node,
                "E205",
                format!("{n} is outside its integer range"),
            );
        }
        let analysis = self.static_values();
        let invalid_placement = matches!(n, "grid_col" | "grid_row" | "col_span" | "row_span")
            && analysis.origins(&value).flatten().any(|value| {
                base(value.ty) == TY_INT_ID
                    && analysis
                        .scalar_origin(value)
                        .is_some_and(|bits| !(1..=MAX_GRID_TRACKS as i64).contains(&(bits as i64)))
            });
        if invalid_placement {
            self.error(site, &node, "E309", format!("`{n}` must be in 1..=64"));
        }
        let cases = if n == "dir"
            && node
                .ancestors()
                .find_map(ast::Node::cast)
                .and_then(|node| node.name())
                .is_some_and(|n| name(&n) == "grid_lanes")
        {
            Some(fret_loader::schema::GridLanesDirKeyword::NAMES)
        } else {
            nodes::builtin_property_keywords(n)
        };
        if let Some(cases) = cases {
            self.property_keyword(
                site,
                &node,
                n,
                &value,
                cases,
                matches!(n, "aria_current" | "pixel_snap") || hint.is_some_and(optional),
            );
        }
        if n == "letter_spacing" {
            self.non_percent_length(site, &node, &value)?;
        }
        if self.mod_site(site) {
            let folded = tokens::fold(value.clone());
            if n == "box_shadow" && self.checked.types.list_elem(folded.ty).is_some() {
                return self.mod_shadow_list(site, &node, folded);
            }
            if resources::mod_property_cost(&self.checked.types, self.profile, n, &folded).is_none()
            {
                self.error(
                    site,
                    &node,
                    "E613",
                    format!("`{n}` exceeds the Mod property bounds"),
                );
            }
            if resources::mod_composite_property(n) {
                return Some(folded);
            }
        }
        Some(value)
    }

    fn scroll_bounce(&mut self, site: Site, node: &SyntaxNode, value: Expr) -> Option<Expr> {
        use scroll_bounce_record::*;
        let members = self.checked.types.get(value.ty).filter(|record| {
            record.kind == NominalTypeKind::Struct && record.members.len() == FIELDS.len()
        });
        let fields = FIELDS.map(|(name, ty)| {
            let (index, actual) = self.checked.types.field(value.ty, name)?;
            (actual == ty).then_some((name, ty, index))
        });
        if members.is_none() || fields.iter().any(Option::is_none) {
            self.error(site, node, "E205", "scroll_bounce expects null or a record with enabled: Bool, resistance: Ratio, max_overscroll: Length, response: Number, and damping: Number");
            return None;
        }
        let mut indices = Vec::with_capacity(FIELDS.len());
        for (name, ty, index) in fields.into_iter().flatten() {
            indices.push(index);
            if ty == TY_BOOL_ID {
                continue;
            }
            if ty == TY_LENGTH_ID {
                let analysis = self.static_values();
                if analysis
                    .projected_origins(&value, Some(index))
                    .flatten()
                    .any(|field| analysis.contains_percent_length(field))
                {
                    self.error(
                        site,
                        node,
                        "E205",
                        "NonPercentLength excludes percent lengths",
                    );
                    return None;
                }
            }
            let range = match name {
                "damping" => DAMPING,
                "resistance" => RESISTANCE,
                "response" => RESPONSE,
                _ => MAX_OVERSCROLL,
            };
            let analysis = self.static_values();
            let invalid = analysis
                .projected_origins(&value, Some(index))
                .flatten()
                .any(|origin| {
                    analysis.scalar_origin(origin).is_some_and(|bits| {
                        if ty == TY_LENGTH_ID {
                            let (unit, bits) = length_parts(bits);
                            let magnitude = f64::from(f32::from_bits(bits));
                            !magnitude.is_finite()
                                || magnitude < 0.0
                                || unit == LEN_TAG_PX && !range.contains(&magnitude)
                        } else {
                            !range.contains(&f64::from_bits(bits))
                        }
                    })
                });
            if invalid {
                self.error(
                    site,
                    node,
                    "E205",
                    format!(
                        "scroll_bounce.{name} must be finite and in {}..={}",
                        range.start(),
                        range.end()
                    ),
                );
                return None;
            }
        }
        if indices.iter().copied().eq(0..FIELDS.len() as u16) {
            return Some(value);
        }
        let ty = self.checked.types.anonymous(
            NominalTypeKind::Struct,
            FIELDS
                .into_iter()
                .map(|(name, ty)| (name.to_owned(), ty))
                .collect(),
        );
        let ty = self.type_result(ty, site, node)?;
        Some(Expr {
            ty: if optional(value.ty) { nullable(ty) } else { ty },
            kind: ExprKind::Reorder {
                receiver: Box::new(value),
                indices,
            },
        })
    }

    fn property_keyword(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        n: &str,
        value: &Expr,
        cases: &[&str],
        allows_null: bool,
    ) {
        let allows_string = matches!(
            n,
            "nine_slice_x" | "nine_slice_y" | "visible_chars_mode" | "cursor"
        );
        let allows_bool = matches!(
            n,
            "wrap" | "aria_current" | "focusable" | "pixel_snap" | "truncate"
        );
        let valid_type = (allows_null || !optional(value.ty))
            && match base(value.ty) {
                TY_U64_ID => true,
                TY_BOOL_ID => allows_bool,
                TY_LENGTH_ID => n == "fit_tolerance",
                TY_STRING_ID => allows_string,
                TY_ASSET_CURSOR_ID => n == "cursor",
                TY_NULL_BASE_ID => allows_null,
                _ => false,
            };
        let analysis = self.static_values();
        let invalid_origin =
            analysis
                .origins(value)
                .flatten()
                .any(|origin| match base(origin.ty) {
                    TY_U64_ID => analysis.scalar_origin(origin).is_some_and(|bits| {
                        !cases.iter().any(|case| bits == blake3_64(case.as_bytes()))
                    }),
                    TY_STRING_ID if allows_string && n != "cursor" => {
                        text(origin).is_some_and(|raw| {
                            let normalized = raw.replace('-', "_");
                            !cases.iter().any(|case| *case == normalized)
                        })
                    }
                    _ => false,
                });
        if !valid_type || invalid_origin {
            let suggestion = std::iter::once(node.clone())
                .chain(node.descendants())
                .filter_map(ast::DotEnum::cast)
                .filter_map(|dot| dot.member())
                .map(|tok| tok.text().to_owned())
                .find(|text| !cases.contains(&text.as_str()))
                .and_then(|bad| closest_keyword(&bad, cases));
            let message = if n == "display" {
                "display expects .auto, .none or .contents".to_owned()
            } else if n == "border_style" {
                "border_style expects .solid or .dashed".to_owned()
            } else if let Some(hint) = suggestion {
                format!("invalid `{n}` value; did you mean `.{hint}`?")
            } else if cases.len() <= 8 {
                let list = cases
                    .iter()
                    .map(|case| format!(".{case}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("`{n}` expects one of {list}")
            } else {
                format!("invalid `{n}` keyword value")
            };
            self.error(site, node, "E205", message);
        }
    }

    fn property_record(
        &mut self,
        site: Site,
        env: &Env,
        record: &ast::RecordExpr,
        layout: RecordLayout,
        restrict: bool,
    ) -> Option<Expr> {
        let node = record.syntax();
        for field in record.items().filter_map(|entry| match entry {
            ast::RecordEntry::Field(field) => field.key(),
            ast::RecordEntry::Spread(_) => None,
        }) {
            let name = key(&field);
            if layout.hint(&name).is_none() {
                self.error(
                    site,
                    field.syntax(),
                    "E205",
                    format!("unknown record field `{name}`"),
                );
                return None;
            }
        }
        // The assembled shadow owns its offset bounds. Its fields are not node positions.
        let style_fields = restrict && !matches!(layout, RecordLayout::DropShadow);
        let mut fields =
            self.record_fields(site, env, record, style_fields, |name| layout.hint(name))?;
        for (name, value) in &mut fields {
            let Some(ty) = layout.hint(name) else {
                self.error(site, node, "E205", format!("unknown record field `{name}`"));
                return None;
            };
            *value = self.assign(site, node, value.clone(), ty)?;
        }
        let zero = || constant(TY_LENGTH_ID, length_bits(LEN_TAG_PX, 0.0));
        let null = || constant(TY_NULL_LITERAL, 0);
        let default_ratio = || constant(TY_RATIO_ID, 0.5_f64.to_bits());
        let slots = match layout {
            RecordLayout::Insets => {
                use insets_record::*;
                let x = fields.remove("x");
                let y = fields.remove("y");
                let mut slots = [("", zero()), ("", zero()), ("", zero()), ("", zero())];
                slots[BOTTOM] = (
                    "bottom",
                    fields
                        .remove("bottom")
                        .or_else(|| y.clone())
                        .unwrap_or_else(zero),
                );
                slots[END] = (
                    "end",
                    fields
                        .remove("end")
                        .or_else(|| fields.remove("right"))
                        .or_else(|| x.clone())
                        .unwrap_or_else(zero),
                );
                slots[START] = (
                    "start",
                    fields
                        .remove("start")
                        .or_else(|| fields.remove("left"))
                        .or(x)
                        .unwrap_or_else(zero),
                );
                slots[TOP] = ("top", fields.remove("top").or(y).unwrap_or_else(zero));
                Vec::from(slots)
            }
            RecordLayout::DropShadow => Vec::from([
                ("blur", fields.remove("blur").unwrap_or_else(zero)),
                (
                    "color",
                    fields.remove("color").unwrap_or_else(|| Expr {
                        ty: TY_COLOR_ID,
                        kind: ExprKind::Constant(Constant::Color([0, 0, 0, 1.0_f32.to_bits()])),
                    }),
                ),
                ("x", fields.remove("x").unwrap_or_else(zero)),
                ("y", fields.remove("y").unwrap_or_else(zero)),
            ]),
            RecordLayout::TextShadow => {
                use text_shadow_record::*;
                let mut slots = [("", zero()), ("", zero()), ("", zero()), ("", zero())];
                let color = fields.remove("color");
                let x = fields.remove("x").or_else(|| fields.remove("offset_x"));
                let y = fields.remove("y").or_else(|| fields.remove("offset_y"));
                let (Some(color), Some(x), Some(y)) = (color, x, y) else {
                    self.error(
                        site,
                        node,
                        "E205",
                        "text_shadow requires color and both offsets",
                    );
                    return None;
                };
                slots[BLUR_4] = ("blur", fields.remove("blur").unwrap_or_else(zero));
                slots[COLOR_4] = ("color", color);
                slots[X_4] = ("x", x);
                slots[Y_4] = ("y", y);
                Vec::from(slots)
            }
            RecordLayout::SplitScope => {
                use split_scope_record::*;
                let mut slots = std::array::from_fn::<_, CANONICAL_LEN, _>(|_| ("", zero()));
                slots[LEAF_MIN] = ("leaf_min", fields.remove("leaf_min").unwrap_or_else(zero));
                slots[MAX_SPLIT] = (
                    "max_split",
                    fields
                        .remove("max_split")
                        .or_else(|| fields.remove("max"))
                        .unwrap_or_else(|| {
                            constant(TY_LENGTH_ID, length_bits(LEN_TAG_PX, f32::MAX))
                        }),
                );
                slots[MIN_FIELD] = ("min_field", fields.remove("min_field").unwrap_or_else(zero));
                slots[MIN_SPLIT] = (
                    "min_split",
                    fields
                        .remove("min_split")
                        .or_else(|| fields.remove("min"))
                        .unwrap_or_else(zero),
                );
                slots[RATIO] = (
                    "ratio",
                    fields.remove("ratio").unwrap_or_else(default_ratio),
                );
                Vec::from(slots)
            }
            RecordLayout::Border => {
                use border_edge_record::*;
                let mut slots = std::array::from_fn::<_, CANONICAL_LEN, _>(|_| ("", null()));
                slots[COLOR] = ("color", fields.remove("color").unwrap_or_else(null));
                let style = fields.remove("style").unwrap_or_else(null);
                self.property_keyword(
                    site,
                    node,
                    "border_style",
                    &style,
                    BorderStyleKeyword::NAMES,
                    true,
                );
                slots[STYLE] = ("style", style);
                slots[WIDTH] = ("width", fields.remove("width").unwrap_or_else(null));
                Vec::from(slots)
            }
        };
        let members = slots
            .iter()
            .map(|(name, _)| Some(((*name).to_owned(), layout.hint(name)?)))
            .collect::<Option<Vec<_>>>()?;
        let ty = self
            .checked
            .types
            .anonymous(NominalTypeKind::Struct, members);
        let ty = self.type_result(ty, site, node)?;
        self.slotted(
            site,
            node,
            ty,
            slots.into_iter().map(|(_, value)| value).collect(),
        )
    }

    fn mod_shadow_cost(&self, layers: &Expr) -> Option<(u16, f32)> {
        // Alternatives are mutually exclusive. Sum the layers in each stack,
        // then take the largest stack cost and radius across all alternatives.
        let analysis = self.static_values();
        let mut max_count = 0;
        let mut peak = 0.0_f32;
        for stack in analysis.origins(layers) {
            let stack = stack?;
            if stack.ty == TY_NULL_LITERAL {
                continue;
            }
            let ExprKind::Composite { slots } = &stack.kind else {
                return None;
            };
            let mut count = 0;
            for (_, layer) in slots {
                let mut layer_cost = 0;
                for candidate in analysis.origins(layer) {
                    let (cost, radius) = resources::mod_property_cost(
                        &self.checked.types,
                        self.profile,
                        "box_shadow",
                        candidate?,
                    )?;
                    layer_cost = layer_cost.max(cost);
                    peak = peak.max(radius);
                }
                count += layer_cost;
            }
            max_count = max_count.max(count);
        }
        Some((max_count, peak))
    }

    fn mod_shadow_list(&mut self, site: Site, node: &SyntaxNode, layers: Expr) -> Option<Expr> {
        // The v1 Mod admission reader charges one layer for a positive top-level
        // blur slot. Retain that peak and reserve the additional layers here.
        let Some((count, peak)) = self.mod_shadow_cost(&layers) else {
            self.error(
                site,
                node,
                "E613",
                "box_shadow layer exceeds the Mod property bounds",
            );
            return None;
        };
        let reserved = &mut self.checked.admission.offscreen_layers;
        *reserved = reserved.saturating_add(count.saturating_sub(1));
        let blur = constant(TY_LENGTH_ID, length_bits(LEN_TAG_DP, peak));
        self.finish_record(
            site,
            node,
            None,
            None,
            BTreeMap::from([("blur".into(), blur), ("layers".into(), layers)]),
        )
    }

    fn shadow_expr(
        &mut self,
        site: Site,
        env: &Env,
        ast: ast::Expr,
        restrict: bool,
    ) -> Option<Expr> {
        let ast = structure::ungroup(ast)?;
        let node = ast.syntax().clone();
        let value = match ast {
            ast::Expr::Ternary(choice) => {
                let mut args = choice.operands();
                let test = args.next()?;
                let condition = self.condition(site, env, test.clone())?;
                let yes =
                    self.shadow_expr(site, &narrowed(env, &test, true), args.next()?, restrict)?;
                let no =
                    self.shadow_expr(site, &narrowed(env, &test, false), args.next()?, restrict)?;
                return self.merge_shadows(site, &node, condition, yes, no);
            }
            ast::Expr::Match(m) => {
                let input = self.expr(site, env, m.scrutinee()?, None)?;
                if !self.public(site, &node, &input, "a match scrutinee", false) {
                    return None;
                }
                let mut patterns = Vec::new();
                let mut arms = Vec::new();
                for arm in m.arms() {
                    let mut inner = env.clone();
                    let pattern = arm.pattern()?;
                    let (condition, typed) = self.pattern(site, &mut inner, &pattern, &input)?;
                    patterns.push((pattern, typed));
                    arms.push((
                        condition,
                        self.shadow_expr(site, &inner, arm.value()?, restrict)?,
                    ));
                }
                self.check_match(site, &node, input.ty, &patterns);
                let (_, mut result) = arms.pop()?;
                for (condition, value) in arms.into_iter().rev() {
                    result = self.merge_shadows(site, &node, condition, value, result)?;
                }
                return Some(result);
            }
            ast::Expr::List(list) => {
                let mut layers = Vec::new();
                for item in list.items() {
                    let ast::ListItem::Value(item) = item else {
                        self.error(
                            site,
                            &node,
                            "E205",
                            "box_shadow expects individual shadow records",
                        );
                        return None;
                    };
                    if layers.len() == MAX_BOX_SHADOWS {
                        self.error(site, &node, "E205", "box_shadow supports at most 4 layers");
                        return None;
                    }
                    let layer = self.shadow_expr(site, env, item, restrict)?;
                    if optional(layer.ty)
                        || layer.ty == TY_NULL_LITERAL
                        || self.checked.types.list_elem(layer.ty).is_some()
                    {
                        self.error(
                            site,
                            &node,
                            "E205",
                            "each box_shadow layer must be a non-null record",
                        );
                        return None;
                    }
                    layers.push(layer);
                }
                return self.shadow_list(site, &node, layers);
            }
            ast::Expr::Record(record) => {
                let fields = self.record_fields(site, env, &record, restrict, |name| {
                    (name == "inset").then_some(TY_BOOL_ID)
                })?;
                self.finish_record(site, &node, None, None, fields)?
            }
            other => self.expr(site, env, other, None)?,
        };
        if restrict && !self.public(site, &node, &value, "box_shadow", true) {
            return None;
        }
        if value.ty == TY_NULL_LITERAL {
            return Some(value);
        }
        if let Some(elem) = self.checked.types.list_elem(value.ty) {
            return self.typed_shadows(site, &node, value, elem);
        }
        self.box_shadow(site, &node, value)
    }

    fn merge_shadows(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        condition: Expr,
        mut yes: Expr,
        mut no: Expr,
    ) -> Option<Expr> {
        // A single record can share a list branch's type as a singleton.
        if merge_branch_types(yes.ty, no.ty).is_none() {
            if self.checked.types.list_elem(yes.ty).is_none() {
                yes = self.shadow_list(site, node, vec![yes])?;
            }
            if self.checked.types.list_elem(no.ty).is_none() {
                no = self.shadow_list(site, node, vec![no])?;
            }
        }
        self.merge(site, node, condition, yes, no)
    }

    fn shadow_type(&mut self, site: Site, node: &SyntaxNode) -> Option<Ty> {
        let ty = self.checked.types.anonymous(
            NominalTypeKind::Struct,
            SHADOW_FIELDS
                .iter()
                .map(|(name, ty)| ((*name).into(), *ty))
                .collect(),
        );
        self.type_result(ty, site, node)
    }

    fn shadow_list(&mut self, site: Site, node: &SyntaxNode, layers: Vec<Expr>) -> Option<Expr> {
        let ty = self.shadow_type(site, node)?;
        let list = self.checked.types.list(nullable(ty));
        let list = self.type_result(list, site, node)?;
        self.slotted(site, node, list, layers)
    }

    fn typed_shadows(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        value: Expr,
        elem: Ty,
    ) -> Option<Expr> {
        if optional(elem) {
            self.error(
                site,
                node,
                "E205",
                "box_shadow requires non-null list elements",
            );
            return None;
        }
        if self.static_values().origins(&value).flatten().any(|origin| {
            matches!(&origin.kind, ExprKind::Composite { slots } if slots.len() > MAX_BOX_SHADOWS)
        }) {
            self.error(site, node, "E205", "box_shadow supports at most 4 layers");
            return None;
        }
        // Named structs use declaration order. Project only the bounded prefix,
        // guarding each index and using null for absent slots in a short list.
        let present = if optional(value.ty) {
            unary(base(value.ty), OP_UNWRAP_OPT, 0, value.clone())
        } else {
            value.clone()
        };
        let len = unary(TY_INT_ID, OP_LIST_LEN, 0, present.clone());
        let mut layers = Vec::with_capacity(MAX_BOX_SHADOWS);
        for index in 0..MAX_BOX_SHADOWS {
            let index = constant(TY_INT_ID, index as u64);
            let exists = binary(
                TY_BOOL_ID,
                OP_PURE_ARITH,
                ARITH_GT,
                len.clone(),
                index.clone(),
            );
            let layer = Expr {
                ty: elem,
                kind: ExprKind::Index {
                    receiver: Box::new(present.clone()),
                    index: Box::new(index),
                    optional: false,
                },
            };
            let layer = self.box_shadow(site, node, layer)?;
            layers.push(branch(
                nullable(layer.ty),
                exists,
                layer,
                constant(TY_NULL_LITERAL, 0),
            ));
        }
        let layers = self.shadow_list(site, node, layers)?;
        Some(if optional(value.ty) {
            branch(
                nullable(layers.ty),
                unary(TY_BOOL_ID, OP_IS_NULL, 0, value),
                constant(TY_NULL_LITERAL, 0),
                layers,
            )
        } else {
            layers
        })
    }

    fn box_shadow(&mut self, site: Site, node: &SyntaxNode, value: Expr) -> Option<Expr> {
        let present = if optional(value.ty) {
            unary(base(value.ty), OP_UNWRAP_OPT, 0, value.clone())
        } else {
            value.clone()
        };
        let members = self
            .checked
            .types
            .get(present.ty)
            .filter(|nominal| nominal.kind == NominalTypeKind::Struct)
            .map(|nominal| nominal.members.clone());
        let Some(members) = members else {
            self.error(
                site,
                node,
                "E205",
                "box_shadow expects a shadow record, a list of records, or null",
            );
            return None;
        };
        if let Some((name, _)) = members
            .iter()
            .find(|(name, _)| !SHADOW_FIELDS.iter().any(|(allowed, _)| name == allowed))
        {
            self.error(site, node, "E205", format!("unknown shadow field `{name}`"));
            return None;
        }
        let mut fields = Vec::with_capacity(SHADOW_FIELDS.len());
        for (name, expected) in SHADOW_FIELDS {
            let field = if let Some((index, (_, ty))) = members
                .iter()
                .enumerate()
                .find(|(_, (field, _))| field == name)
            {
                let index = u16::try_from(index).ok()?;
                if let ExprKind::Composite { slots } = &present.kind {
                    slots.iter().find(|(slot, _)| *slot == index)?.1.clone()
                } else {
                    Expr {
                        ty: *ty,
                        kind: ExprKind::Field {
                            receiver: Box::new(present.clone()),
                            index,
                            optional: false,
                        },
                    }
                }
            } else {
                match name {
                    "color" => {
                        self.error(site, node, "E205", "box_shadow requires a color");
                        return None;
                    }
                    "inset" => constant(TY_BOOL_ID, 0),
                    _ => constant(TY_LENGTH_ID, length_bits(LEN_TAG_PX, 0.0)),
                }
            };
            fields.push(self.assign(site, node, field, expected)?);
        }
        let ty = self.shadow_type(site, node)?;
        let shadow = self.slotted(site, node, ty, fields)?;
        Some(if optional(value.ty) {
            branch(
                nullable(ty),
                unary(TY_BOOL_ID, OP_IS_NULL, 0, value),
                constant(TY_NULL_LITERAL, 0),
                shadow,
            )
        } else {
            shadow
        })
    }
}

fn closest_keyword<'a>(input: &str, cases: &[&'a str]) -> Option<&'a str> {
    if let Some(&suffix_match) = cases.iter().find(|&&case| {
        case.ends_with(input)
            && case
                .strip_suffix(input)
                .is_some_and(|prefix| prefix.ends_with('_'))
    }) {
        return Some(suffix_match);
    }
    let a = input.as_bytes();
    let mut best: Option<(usize, &'a str)> = None;
    for &case in cases {
        let b = case.as_bytes();
        if a.len().abs_diff(b.len()) > 2 {
            continue;
        }
        let mut prev: Vec<usize> = (0..=b.len()).collect();
        let mut curr = vec![0usize; b.len() + 1];
        for (i, &ca) in a.iter().enumerate() {
            curr[0] = i + 1;
            for (j, &cb) in b.iter().enumerate() {
                let cost = usize::from(ca != cb);
                curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        let distance = prev[b.len()];
        if distance <= 2 && best.is_none_or(|(best_dist, _)| distance < best_dist) {
            best = Some((distance, case));
        }
    }
    best.map(|(_, case)| case)
}

pub(in crate::typecheck) fn property_type(n: &str) -> Option<Ty> {
    Some(match n {
        "w" | "h" | "size" | "len" => TY_SIZE_SPEC_ID,
        "padding"
        | "pad"
        | "pad_x"
        | "pad_y"
        | "pad_start"
        | "pad_end"
        | "pad_top"
        | "pad_bottom"
        | "gap"
        | "gap_x"
        | "gap_y"
        | "width"
        | "height"
        | "radius"
        | "offset"
        | "offset_x"
        | "offset_y"
        | "spread"
        | "font_size"
        | "letter_spacing"
        | "extent"
        | "min"
        | "max"
        | "blur"
        | "backdrop_blur"
        | "filter_blur"
        | "margin"
        | "margin_x"
        | "margin_y"
        | "margin_start"
        | "margin_end"
        | "margin_top"
        | "margin_bottom"
        | "inset"
        | "inset_start"
        | "inset_end"
        | "inset_top"
        | "inset_bottom"
        | "row_gap"
        | "column_gap"
        | "border_width"
        | "border_x_width"
        | "border_y_width"
        | "border_start_width"
        | "border_end_width"
        | "border_left_width"
        | "border_right_width"
        | "border_top_width"
        | "border_bottom_width"
        | "radius_top_start"
        | "radius_top_end"
        | "radius_bottom_start"
        | "radius_bottom_end"
        | "hit_slop"
        | "x"
        | "y" => TY_LENGTH_ID,
        "color" | "border_color" | "tint" | "fill" => TY_COLOR_ID,
        "text_gradient" | "border_gradient" => nullable(TY_GRADIENT_ID),
        "fallback_color" => nullable(TY_COLOR_ID),
        "min_lines" | "font_weight" | "max_lines" | "iterations_count" | "grid_col"
        | "grid_row" | "col_span" | "row_span" | "max_length" => TY_INT_ID,
        "caret_blink_ms" | "visible_chars" => nullable(TY_INT_ID),
        "aspect_ratio" | "visible_ratio" | "radial_fill" | "backdrop_saturation" => {
            nullable(TY_NUMBER_ID)
        }
        "opacity" | "scale" | "scale_x" | "scale_y" | "inset_scale" | "origin_x" | "origin_y" => {
            TY_NUMBER_ID
        }
        "ratio" | "corner_smoothing" => TY_RATIO_ID,
        "line_height" => TY_RATIO_SCALE_ID,
        "rotate" | "radial_start_angle" => TY_ANGLE_ID,
        "font_family" => TY_STRING_ID,
        "path" => nullable(TY_STRING_ID),
        "lang" | "text_effect" | "color_matrix" | "filter" => nullable(TY_STRING_ID),
        "duration" | "delay" => TY_DURATION_ID,
        "src" => TY_ASSET_IMAGE_ID,
        "texture" | "fallback_texture" => nullable(TY_ASSET_IMAGE_ID),
        "dense"
        | "reverse"
        | "cross_stretch"
        | "selectable"
        | "remember"
        | "select_all_on_focus"
        | "deselect_on_focus_loss"
        | "middle_mouse_paste"
        | "primary_enter_submit"
        | "clear_on_escape"
        | "omit_center"
        | "radial_clockwise"
        | "mirror_rtl" => TY_BOOL_ID,
        "ime_purpose" | "input_mode" | "enter_key_hint" | "a11y" | "role" | "a11y_role"
        | "a11y_live" | "aria_live" | "bg_clip" | "border_style" => TY_U64_ID,
        "a11y_label"
        | "aria_label"
        | "a11y_description"
        | "aria_description"
        | "a11y_keyshortcuts"
        | "aria_keyshortcuts"
        | "aria_roledescription" => nullable(TY_STRING_ID),
        "aria_hidden" | "aria_invalid" | "a11y_invalid" | "aria_busy" => TY_BOOL_ID,
        "aria_expanded" | "aria_pressed" | "aria_required" => nullable(TY_BOOL_ID),
        "aria_errormessage" | "aria_orientation" | "aria_sort" | "forward_focus" | "clear_text" => {
            nullable(TY_U64_ID)
        }
        "touch_action" | "safe_area" | "fill_rule" | "stroke_linecap" | "stroke_linejoin" => {
            TY_U64_ID
        }
        "stroke_width" => TY_LENGTH_ID,
        _ => return None,
    })
}
