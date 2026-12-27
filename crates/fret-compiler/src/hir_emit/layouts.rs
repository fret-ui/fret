//! Intern expression layouts in definition order, including checked dependency
//! bodies whose executable templates are pruned by component reachability.
use super::*;

fn operand(arg: &HirArg) -> Option<ExprId> {
    match *arg {
        HirArg::Named(_, id) | HirArg::Value(id) => Some(id),
        _ => None,
    }
}
impl Image {
    pub(super) fn default_arguments(
        &mut self,
        b: &BodyHir,
        owner: OwnerId,
        id: ExprId,
    ) -> Result<()> {
        if let Some(&HirExpr::Call { callee, args }) = b.exprs().get(id)
            && sema::body_path_string(b, callee).as_deref() == Some("t")
        {
            for arg in args.get(b.args()).ok_or(INVALID)? {
                if let &HirArg::Named(_, e) = arg
                    && let Some(&HirExpr::Record(fields)) = b.exprs().get(e)
                {
                    let mut members = Vec::new();
                    for field in fields.get(b.args()).ok_or(INVALID)? {
                        let &HirArg::Named(k, value) = field else {
                            return Ok(());
                        };
                        let ty = match b.exprs().get(value) {
                            Some(HirExpr::Literal(Literal::Str(_))) => TY_STRING_ID,
                            Some(HirExpr::Literal(Literal::Int(_))) => TY_INT_ID,
                            _ => return Ok(()),
                        };
                        members.push((b.text(k).ok_or(INVALID)?, ty));
                    }
                    let ty = self.record_layout("args", members)?;
                    self.layouts.insert((owner, e), ty);
                }
            }
        }
        Ok(())
    }
    fn structure(&mut self, fields: &[(&str, u16)]) -> Result<u16> {
        self.types
            .anonymous(
                NominalTypeKind::Struct,
                fields.iter().map(|&(n, t)| (n.to_owned(), t)).collect(),
            )
            .map_err(|_| CAP)
    }
    fn tuple(&mut self, ts: impl IntoIterator<Item = u16>) -> Result<u16> {
        self.types.tuple(ts).map_err(|_| CAP)
    }
    fn list(&mut self, t: u16) -> Result<u16> {
        self.types.list(t).map_err(|_| CAP)
    }
    pub(super) fn record_layout(&mut self, key: &str, mut fields: Vec<(&str, u16)>) -> Result<u16> {
        let nullable = |t| t | NULLABLE_TYPE_BIT;
        let l = TY_LENGTH_ID;
        let color = TY_COLOR_ID;
        match key {
            "border" | "border_start" | "border_end" | "border_top" | "border_bottom" => self
                .structure(&[
                    ("color", nullable(color)),
                    ("style", nullable(TY_U64_ID)),
                    ("width", nullable(l)),
                ]),
            "pad" | "padding" | "margin" | "inset" | "hit_slop" => {
                self.structure(&[("bottom", l), ("end", l), ("start", l), ("top", l)])
            }
            "split_scope" => self.structure(&[
                ("leaf_min", l),
                ("max_split", l),
                ("min_field", l),
                ("min_split", l),
                ("ratio", TY_RATIO_ID),
            ]),
            "text_shadow" | "drop_shadow" => {
                self.structure(&[("blur", l), ("color", color), ("x", l), ("y", l)])
            }
            _ => {
                fields.sort_unstable();
                let raw = self.structure(&fields)?;
                if key == "shadow" || key == "box_shadow" {
                    self.structure(&[
                        ("blur", l),
                        ("color", color),
                        ("inset", TY_BOOL_ID),
                        ("offset_x", l),
                        ("offset_y", l),
                        ("spread", l),
                    ])
                } else {
                    Ok(raw)
                }
            }
        }
    }
    fn named_layout(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        origin: OwnerId,
        label: &str,
    ) -> Result<Option<u16>> {
        if let Ok(t) = expression::ty(label) {
            return Ok(Some(t));
        }
        let Ok(t) = r.resolve_named_type(
            origin.file,
            label.trim_end_matches('?'),
            &[],
            &BTreeMap::new(),
        ) else {
            return Ok(None);
        };
        Ok(Some(
            self.project(i, &r.types, t, 0)?
                | if label.ends_with('?') {
                    NULLABLE_TYPE_BIT
                } else {
                    0
                },
        ))
    }
    pub(super) fn layouts(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        origin: OwnerId,
        b: &BodyHir,
    ) -> Result<()> {
        for s in b.stmts() {
            if let HirStmt::Declare(
                Declaration::Let | Declaration::State | Declaration::Computed | Declaration::Output,
                block,
            ) = *s
            {
                for st in b.block(block).ok_or(INVALID)? {
                    if let HirStmt::Type(t) = *st {
                        self.annotation(i, r, origin, b, t)?;
                    }
                }
            }
        }
        let mut keys = BTreeMap::new();
        for &attr in b.attrs().values() {
            if let HirAttr::Property(Some(k), e) = attr {
                keys.insert(sema::unwrap_group(b, e), b.text(k).ok_or(INVALID)?);
            }
        }
        for a in b.attachments().values() {
            if let AttachmentKind::ThemeApply(e) = a.kind {
                keys.insert(e, "apply");
            }
            if matches!(a.kind, AttachmentKind::Directive(_)) {
                for &arg in a.args.get(b.args()).unwrap_or_default() {
                    if let HirArg::Named(k, e) = arg
                        && b.text(k) == Some("params")
                    {
                        keys.insert(sema::unwrap_group(b, e), "params");
                    }
                }
            }
        }
        for (_, expr) in b.exprs().iter() {
            match *expr {
                HirExpr::Call { args, .. } | HirExpr::Record(args) => {
                    for arg in args.get(b.args()).ok_or(INVALID)? {
                        if let HirArg::Named(k, e) = *arg {
                            keys.insert(sema::unwrap_group(b, e), b.text(k).ok_or(INVALID)?);
                        }
                    }
                }
                _ => {}
            }
        }
        for (id, &expr) in b.exprs().iter().collect::<Vec<_>>().into_iter().rev() {
            if let Some(&key) = keys.get(&id) {
                match expr {
                    HirExpr::List(args) => {
                        for e in args
                            .get(b.args())
                            .ok_or(INVALID)?
                            .iter()
                            .filter_map(operand)
                        {
                            keys.insert(e, key);
                        }
                    }
                    HirExpr::Match { arms, .. } => {
                        for &s in b.block(arms).unwrap_or_default() {
                            if let HirStmt::ValueArm(arm) = s {
                                for &s in b.block(arm).unwrap_or_default() {
                                    if let HirStmt::Expr(e) = s {
                                        keys.insert(sema::unwrap_group(b, e), key);
                                    }
                                }
                            }
                        }
                    }
                    HirExpr::Ternary {
                        then_expr,
                        else_expr,
                        ..
                    } => {
                        keys.insert(then_expr, key);
                        keys.insert(else_expr, key);
                    }
                    _ => {}
                }
            }
        }
        let typed = i.typed.get(&origin);
        let label = |id: ExprId| typed?.expr_type_labels.get(id.index())?.as_deref();
        let mut known = BTreeMap::new();
        for (id, &expr) in b.exprs().iter() {
            let key = keys.get(&id).copied().unwrap_or_default();
            let infer = |e: ExprId| {
                known
                    .get(&e)
                    .copied()
                    .or_else(|| expression::ty(label(e)?).ok())
            };
            if key == "placement"
                && matches!(expr, HirExpr::DotMember { .. } | HirExpr::Ternary { .. })
                && b.stmts().iter().any(|s| matches!(s, HirStmt::Wraps(..)))
            {
                self.types.prelude_enum("Placement").map_err(|_| INVALID)?;
            }
            if key == "orientation"
                && matches!(expr, HirExpr::Ternary { .. } | HirExpr::DotMember { .. })
                && b.stmts().iter().any(|s| matches!(s, HirStmt::Wraps(..)))
            {
                self.types
                    .prelude_enum("Orientation")
                    .map_err(|_| INVALID)?;
            }
            if key == "scroll_bounce" {
                let ty = self.structure(&fret_loader::schema::scroll_bounce_record::FIELDS)?;
                if matches!(expr, HirExpr::Ternary { .. }) {
                    self.layouts.insert((origin, id), ty);
                }
            }
            if key == "clip_path" {
                let point = self.tuple([TY_LENGTH_ID; 2])?;
                let list = self.list(point)?;
                if matches!(expr, HirExpr::List(_)) {
                    self.layouts.insert((origin, id), list);
                }
            }
            if key == "view_box" {
                let rect = self.tuple([TY_NUMBER_ID; 4])?;
                self.layouts.insert((origin, id), rect);
            }
            let ty = match expr {
                HirExpr::Literal(Literal::Int(_)) => TY_INT_ID,
                HirExpr::Literal(Literal::Float(_)) => TY_NUMBER_ID,
                HirExpr::Literal(Literal::Bool(_)) => TY_BOOL_ID,
                HirExpr::Literal(Literal::Str(_) | Literal::RawStr(_)) | HirExpr::FmtString(_) => {
                    TY_STRING_ID
                }
                HirExpr::Literal(Literal::Null) => TY_NULL_LITERAL,
                HirExpr::Literal(Literal::Color(_)) => TY_COLOR_ID,
                HirExpr::Literal(Literal::Length(n)) => {
                    let raw = b.text(n).unwrap_or_default();
                    match sema::split_numeric(raw).map(|(_, u)| u) {
                        Some("ms" | "s") => TY_DURATION_ID,
                        Some("deg" | "rad" | "turn") => TY_ANGLE_ID,
                        Some("x") => TY_RATIO_SCALE_ID,
                        _ => TY_LENGTH_ID,
                    }
                }
                HirExpr::DotMember {
                    has_argument_list: false,
                    ..
                } => TY_U64_ID,
                HirExpr::Ternary {
                    then_expr,
                    else_expr,
                    ..
                } if key == "skin" => {
                    let yes = infer(then_expr).unwrap_or(TY_U64_ID);
                    let no = infer(else_expr).unwrap_or(TY_U64_ID);
                    if yes == TY_NULL_LITERAL {
                        no | NULLABLE_TYPE_BIT
                    } else if no == TY_NULL_LITERAL {
                        yes | NULLABLE_TYPE_BIT
                    } else if yes == no {
                        yes
                    } else {
                        self.tuple([yes | NULLABLE_TYPE_BIT, no | NULLABLE_TYPE_BIT])?
                    }
                }
                HirExpr::Field { field, .. }
                    if b.text(field) == Some("selected_labels")
                        && b.stmts().iter().any(|s| {
                            matches!(
                                *s,
                                HirStmt::Wraps(e, _)
                                    if sema::body_path_string(b, e).as_deref()
                                        == Some("headless::Combobox")
                            )
                        }) =>
                {
                    self.list(TY_STRING_ID | NULLABLE_TYPE_BIT)? | NULLABLE_TYPE_BIT
                }
                HirExpr::Record(args) => {
                    let args = args.get(b.args()).ok_or(INVALID)?;
                    if matches!(
                        key,
                        "pad"
                            | "padding"
                            | "margin"
                            | "inset"
                            | "hit_slop"
                            | "split_scope"
                            | "text_shadow"
                            | "drop_shadow"
                            | "border"
                            | "border_start"
                            | "border_end"
                            | "border_top"
                            | "border_bottom"
                    ) {
                        let ty = self.record_layout(key, Vec::new())?;
                        self.layouts.insert((origin, id), ty);
                        known.insert(id, ty);
                        continue;
                    }
                    if let Some(fields) = label(id)
                        .and_then(|s| s.strip_prefix('{'))
                        .and_then(|s| s.strip_suffix('}'))
                        && !matches!(
                            key,
                            "args"
                                | "inline"
                                | "border"
                                | "border_bottom"
                                | "border_top"
                                | "border_start"
                                | "border_end"
                                | "shadow"
                                | "box_shadow"
                                | "transform"
                                | "outline"
                                | "text_outline"
                                | "scroll_bounce"
                                | "text_shadow"
                                | "drop_shadow"
                                | "pad"
                                | "padding"
                                | "margin"
                                | "hit_slop"
                                | "inset"
                                | "bg_image"
                                | "slice"
                                | "text_style"
                        )
                    {
                        let mut members = Vec::new();
                        for field in fields.split(", ") {
                            let Some((name, ty)) = field.split_once(": ") else {
                                break;
                            };
                            let Some(t) = self.named_layout(i, r, origin, ty)? else {
                                break;
                            };
                            members.push((name, t));
                        }
                        if members.len() == args.len() {
                            let t = self.structure(&members)?;
                            known.insert(id, t);
                            self.layouts.insert((origin, id), t);
                            continue;
                        }
                    }
                    if !matches!(
                        key,
                        "border"
                            | "border_start"
                            | "border_end"
                            | "border_top"
                            | "border_bottom"
                            | "text_shadow"
                            | "drop_shadow"
                            | "shadow"
                            | "box_shadow"
                            | "pad"
                            | "padding"
                            | "margin"
                            | "inset"
                            | "hit_slop"
                            | "transform"
                            | "outline"
                            | "text_outline"
                            | "args"
                            | "inline"
                            | "scroll_bounce"
                            | "file_picker"
                            | "bg_image"
                            | "slice"
                            | "text_style"
                            | "params"
                    ) {
                        continue;
                    }
                    let mut fields = Vec::new();
                    for &arg in args {
                        let HirArg::Named(k, e) = arg else { continue };
                        let n = b.text(k).ok_or(INVALID)?;
                        let ty = match (key, n) {
                            ("args" | "params" | "inline", _) => infer(e),
                            ("bg_image", "src") => Some(TY_ASSET_IMAGE_ID),
                            ("bg_image", "tint") => Some(TY_COLOR_ID),
                            ("bg_image", "fit" | "repeat" | "sampling") => Some(TY_U64_ID),
                            ("bg_image", "slice") => infer(e),
                            ("slice", "top" | "bottom" | "start" | "end") => infer(e),
                            ("text_style", "font_family") => Some(TY_STRING_ID),
                            ("text_style", "font_size" | "letter_spacing") => Some(TY_LENGTH_ID),
                            ("text_style", "font_weight") => Some(TY_INT_ID),
                            ("text_style", "line_height") => Some(TY_RATIO_SCALE_ID),
                            ("text_style", "font_style" | "font_numeric" | "overflow_wrap") => {
                                Some(TY_U64_ID)
                            }
                            ("text_style", "lang") => infer(e).or(Some(TY_STRING_ID)),
                            (_, "color") => Some(TY_COLOR_ID),
                            (_, "inset") => Some(TY_BOOL_ID),
                            (_, "rotate") => Some(TY_ANGLE_ID),
                            (_, "scale" | "scale_x" | "scale_y") => Some(TY_NUMBER_ID),
                            (_, "pivot") => Some(self.tuple([TY_NUMBER_ID; 2])?),
                            _ => property_type(n).or_else(|| infer(e)),
                        };
                        if let Some(t) = ty {
                            fields.push((n, t));
                        }
                    }
                    if fields.len() != args.len() {
                        continue;
                    }
                    self.record_layout(key, fields)?
                }
                HirExpr::Call { callee, args } => {
                    let Some(name) = sema::body_path_string(b, callee) else {
                        continue;
                    };
                    let args = args.get(b.args()).ok_or(INVALID)?;
                    if name == "rich"
                        || (name == "t"
                            && args.iter().any(
                                |a| matches!(*a,HirArg::Named(k,_) if b.text(k)==Some("inline")),
                            ))
                    {
                        TY_RICH_TEXT_ID
                    } else if name == "key_chord_spoken" {
                        let pair = self.tuple([TY_STRING_ID; 2])?;
                        let list = self.list(pair)?;
                        self.tuple([TY_STRING_ID, list])?;
                        TY_STRING_ID
                    } else if name.ends_with("_gradient") {
                        let stop = self.tuple([TY_COLOR_ID, TY_RATIO_ID])?;
                        self.list(stop)?;
                        TY_GRADIENT_ID
                    } else if matches!(name.as_str(), "srgba" | "linear_rgba") {
                        self.tuple([TY_NUMBER_ID; 3])?;
                        TY_COLOR_ID
                    } else if matches!(name.as_str(), "lerp" | "inverse_lerp") {
                        let a = args
                            .first()
                            .and_then(operand)
                            .and_then(infer)
                            .unwrap_or(TY_NUMBER_ID);
                        let b_ty = args.get(1).and_then(operand).and_then(infer).unwrap_or(a);
                        self.tuple([a, b_ty])?;
                        if name == "inverse_lerp" {
                            TY_NUMBER_ID
                        } else {
                            a
                        }
                    } else if name == "remap" && args.len() == 5 {
                        let ts: Vec<u16> = args
                            .iter()
                            .map(|a| operand(a).and_then(infer).unwrap_or(TY_NUMBER_ID))
                            .collect();
                        let out_ty = ts.get(3).copied().unwrap_or(TY_NUMBER_ID);
                        self.tuple(ts)?;
                        out_ty
                    } else if let Some(sym) = r.universe.resolve(origin.file, &name)
                        && sym.kind == ItemKind::Skin
                    {
                        if args.is_empty() {
                            TY_U64_ID
                        } else {
                            let (_, _, body) = r.universe.body(sym.owner).ok_or(INVALID)?;
                            let mut members = vec![TY_U64_ID];
                            for (index, a) in args.iter().enumerate() {
                                let param = body
                                    .params()
                                    .values()
                                    .iter()
                                    .enumerate()
                                    .find(|(idx, p)| match a {
                                        HirArg::Named(k, _) => body.text(p.name) == b.text(*k),
                                        _ => index == *idx,
                                    })
                                    .ok_or(INVALID)?
                                    .1;
                                let t = self.annotation(
                                    i,
                                    r,
                                    sym.owner,
                                    body,
                                    param.ty.ok_or(INVALID)?,
                                )?;
                                members.extend([TY_U64_ID, t]);
                            }
                            self.types
                                .anonymous(
                                    NominalTypeKind::Struct,
                                    members
                                        .into_iter()
                                        .enumerate()
                                        .map(|(j, t)| (j.to_string(), t))
                                        .collect(),
                                )
                                .map_err(|_| CAP)?
                        }
                    } else {
                        continue;
                    }
                }
                HirExpr::List(args) => {
                    let args = args.get(b.args()).ok_or(INVALID)?;
                    match key {
                        "cols" | "rows" if label(id) != Some("List<Int>") => {
                            self.list(TY_TRACK_SIZE_ID)?
                        }
                        "skin" => {
                            self.tuple(args.iter().filter_map(operand).map(|e| match infer(e) {
                                Some(TY_NULL_LITERAL) => TY_U64_ID | NULLABLE_TYPE_BIT,
                                ty => ty.unwrap_or(TY_U64_ID),
                            }))?
                        }
                        "apply" => {
                            let mut values = args.iter().filter_map(operand).collect::<Vec<_>>();
                            let mut element = TY_U64_ID;
                            while let Some(value) = values.pop() {
                                match b.exprs().get(value) {
                                    Some(HirExpr::Literal(Literal::Null)) => {
                                        element |= NULLABLE_TYPE_BIT;
                                        break;
                                    }
                                    Some(HirExpr::Ternary {
                                        then_expr,
                                        else_expr,
                                        ..
                                    }) => values.extend([*then_expr, *else_expr]),
                                    _ => {}
                                }
                            }
                            self.list(element)?
                        }
                        "shadow" | "box_shadow" => {
                            let t = match args.first().and_then(operand).and_then(infer) {
                                Some(t) => t,
                                None => self.record_layout(key, Vec::new())?,
                            };
                            self.list(t | NULLABLE_TYPE_BIT)?
                        }
                        _ if !args.is_empty() => {
                            let Some(elem) = label(id)
                                .and_then(|s| s.strip_prefix("List<"))
                                .and_then(|s| s.strip_suffix('>'))
                            else {
                                continue;
                            };
                            let Some(t) = self
                                .named_layout(i, r, origin, elem)?
                                .or_else(|| args.first().and_then(operand).and_then(infer))
                            else {
                                continue;
                            };
                            self.list(t)?
                        }
                        _ => continue,
                    }
                }
                HirExpr::DotMember {
                    name,
                    has_argument_list: true,
                    ..
                } => match b.text(name) {
                    Some("steps") => self.tuple([TY_U64_ID, TY_INT_ID, TY_U64_ID])?,
                    Some("spring") => self.tuple([TY_U64_ID, TY_DURATION_ID, TY_NUMBER_ID])?,
                    Some("cubic_bezier" | "bezier") => self.tuple([
                        TY_U64_ID,
                        TY_NUMBER_ID,
                        TY_NUMBER_ID,
                        TY_NUMBER_ID,
                        TY_NUMBER_ID,
                    ])?,
                    _ => continue,
                },
                _ => continue,
            };
            known.insert(id, ty);
            if ty >= 32 && ty != TY_NULL_LITERAL {
                self.layouts.insert((origin, id), ty);
            }
        }
        Ok(())
    }
}
