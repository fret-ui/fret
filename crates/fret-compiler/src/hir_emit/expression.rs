use super::*;
use crate::hir::BinaryOp as Op;

/// Symbolic addresses are local to an interface build. Only their stable
/// identities enter the digest, never a runtime slot or a node handle.
pub(crate) struct DefaultSymbols<'a> {
    inputs: &'a Inputs,
    pub(crate) pkg_index: BTreeMap<PackageId, usize>,
    pub(crate) tokens: Vec<(OwnerId, String, String)>,
    pub(crate) globals: Vec<(OwnerId, String)>,
    pub(crate) i18n: Vec<String>,
}

pub(crate) struct DefaultEnv<'a> {
    image: Box<Image>,
    pub(crate) symbols: DefaultSymbols<'a>,
}

impl<'a> DefaultEnv<'a> {
    pub(crate) fn new(inputs: &'a Inputs, pkg_index: BTreeMap<PackageId, usize>) -> Self {
        Self {
            image: Box::new(Image {
                interface_origins: Some(BTreeMap::new()),
                ..Default::default()
            }),
            symbols: DefaultSymbols {
                inputs,
                pkg_index,
                tokens: Vec::new(),
                globals: Vec::new(),
                i18n: Vec::new(),
            },
        }
    }
    pub(crate) fn types(&self) -> &Types {
        &self.image.types
    }
    pub(crate) fn types_mut(&mut self) -> &mut Types {
        &mut self.image.types
    }
    pub(crate) fn string(&self, id: u32) -> Option<&str> {
        self.image.strings.get(id)
    }
    pub(crate) fn project(&mut self, arena: &sema::TypeArena, id: sema::TypeId) -> Option<u16> {
        self.image.project(self.symbols.inputs, arena, id, 0).ok()
    }
    pub(crate) fn nominal_owner(&self, origin: (usize, u32)) -> Option<OwnerId> {
        self.image.interface_origins.as_ref()?.get(&origin).copied()
    }
    pub(crate) fn lower(
        &mut self,
        resolver: &mut HirResolver<'a>,
        origin: OwnerId,
        body: &BodyHir,
        id: ExprId,
        ty: u16,
        params: &BTreeMap<String, (u16, u16)>,
    ) -> Option<Expr> {
        let locals = crate::collect_btree_map(params.iter().map(|(name, &(a, ty))| {
            (
                name.clone(),
                Expr::new(
                    ty,
                    E::Load {
                        opcode: OP_LOAD_PARAM,
                        a,
                        b: 0,
                    },
                ),
            )
        }));
        let mut owner = Owner {
            id: 0,
            origin,
            kind: DagOwnerKind::AppComponent,
            body,
            resolver,
            image: &mut self.image,
            defaults: Some(&mut self.symbols),
            locals,
            bindings: Vec::new(),
            guards: Vec::new(),
            params: Vec::new(),
            records: Vec::new(),
            depth: 0,
            style: Default::default(),
            pruned_ifs: HashMap::new(),
        };
        owner.default_value(id, ty).ok()
    }
}

impl Owner<'_, '_> {
    pub(super) fn default_value(&mut self, id: ExprId, ty: u16) -> Result<Expr> {
        Ok(crate::model::tokens::fold(self.expr(id, Some(ty))?))
    }

    fn projected_type(&mut self, id: sema::TypeId) -> Option<u16> {
        if let Some(env) = &self.defaults {
            self.image
                .project(env.inputs, &self.resolver.types, id, 0)
                .ok()
        } else {
            self.image.projected.get(&id).copied()
        }
    }

    pub(super) fn typed_body(&self, origin: OwnerId) -> Option<&sema::TypedBody> {
        self.image
            .typed
            .get(&origin)
            .or_else(|| self.defaults.as_ref()?.inputs.typed.get(&origin))
            .map(AsRef::as_ref)
    }

    fn annotation_hint(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        h: Handle<HirType>,
    ) -> Option<u16> {
        if let Some(env) = &self.defaults {
            self.image
                .annotation(env.inputs, self.resolver, origin, body, h)
                .ok()
        } else {
            self.image.annotations.get(&(origin, h)).copied()
        }
    }

    fn asset_value(&self, pkg: PackageId, raw: &str, ty: u16) -> Result<Expr> {
        let kind = match ty {
            TY_ASSET_ICON_ID => 1,
            TY_ASSET_IMAGE_ID => 2,
            TY_ASSET_CUE_ID => 3,
            TY_ASSET_FONT_ID => 4,
            TY_ASSET_CURSOR_ID => 5,
            _ => return Err(INVALID),
        };
        let Some(env) = &self.defaults else {
            return Ok(bits(
                ty,
                u64::from(
                    *self
                        .image
                        .resolve_asset_id_for_kind(pkg, raw, kind)
                        .ok_or(INVALID)?,
                ),
            ));
        };
        let spec = env.inputs.specs.get(&pkg).ok_or(INVALID)?;
        let path = crate::manifest::normalize_lexical_relative_path("", raw).ok_or(INVALID)?;
        let resolved = if spec.resources.contains_key(&path) {
            path
        } else {
            spec.resources
                .keys()
                .find(|key| super::tokens::asset_alias(key, &path))
                .cloned()
                .unwrap_or(path)
        };
        let origin = dag::AssetOrigin {
            package: *env.pkg_index.get(&pkg).ok_or(INVALID)?,
            kind,
            path: resolved,
        };
        Ok(Expr::new(
            ty,
            E::Constant(Constant::Asset {
                id: 0,
                origin: origin.into(),
            }),
        ))
    }
}

pub(super) fn as_size(value: Expr) -> Expr {
    if value.ty == TY_LENGTH_ID {
        if let E::Constant(Constant::Bits(raw)) = value.kind {
            bits(TY_SIZE_SPEC_ID, raw)
        } else {
            Expr::new(
                TY_SIZE_SPEC_ID,
                E::Unary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_LENGTH_TO_SIZE,
                    value,
                },
            )
        }
    } else {
        value
    }
}
fn as_track_size(value: Expr) -> Expr {
    if value.ty == TY_LENGTH_ID {
        if let E::Constant(Constant::Bits(raw)) = value.kind {
            bits(TY_TRACK_SIZE_ID, raw)
        } else {
            Expr::new(
                TY_TRACK_SIZE_ID,
                E::Unary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_LENGTH_TO_TRACK,
                    value,
                },
            )
        }
    } else {
        value
    }
}
fn bits(ty: u16, value: u64) -> Expr {
    Expr::new(ty, E::Constant(Constant::Bits(value)))
}
fn as_number(value: Expr) -> Expr {
    if value.ty == TY_NUMBER_ID {
        return value;
    }
    if let Some(number) = crate::model::tokens::fold_unary(dag::ARITH_NUMBER, &value) {
        return bits(TY_NUMBER_ID, number);
    }
    Expr::new(
        TY_NUMBER_ID,
        E::Unary {
            opcode: OP_PURE_ARITH,
            mode: dag::ARITH_NUMBER,
            value,
        },
    )
}

pub(super) fn branch(condition: Expr, yes: Expr, no: Expr) -> Expr {
    // PHI preserves the selected payload. Widen inside the selected arm only.
    let (yes, no) = match (yes.ty, no.ty) {
        (TY_INT_ID, TY_NUMBER_ID) => (as_number(yes), no),
        (TY_NUMBER_ID, TY_INT_ID) => (yes, as_number(no)),
        _ => (yes, no),
    };
    Expr::new(
        merge_branch_types(yes.ty, no.ty).unwrap_or(yes.ty),
        E::Branch { condition, yes, no },
    )
}
// Guard division with branches so a zero divisor never reaches the VM.
// Saturate large quotients before evaluating a potentially overflowing divide.
fn ratio_div(num: Expr, den: Expr, fallback: Expr) -> Expr {
    if let Some(value) = crate::model::tokens::fold_ratio_div(&num, &den, &fallback) {
        return value;
    }
    let op = |ty, mode, left, right| {
        Expr::new(
            ty,
            E::Binary {
                opcode: OP_PURE_ARITH,
                mode,
                left,
                right,
            },
        )
    };
    let unary = |ty, mode, value| {
        Expr::new(
            ty,
            E::Unary {
                opcode: OP_PURE_ARITH,
                mode,
                value,
            },
        )
    };
    let number = |v: f64| bits(TY_NUMBER_ID, v.to_bits());
    let ratio = |v: f64| bits(TY_RATIO_ID, v.to_bits());
    let saturate = |v| unary(TY_RATIO_ID, dag::ARITH_RATIO, v);
    // Widen integer inputs before abs, including i64::MIN.
    let num = as_number(num);
    let den = as_number(den);
    let fallback = saturate(as_number(fallback));
    let abs = |v| unary(TY_NUMBER_ID, dag::ARITH_ABS, v);
    let n = abs(num.clone());
    let d = abs(den.clone());
    let finite = |v| unary(TY_BOOL_ID, ARITH_IS_FINITE, v);
    let positive = |v| op(TY_BOOL_ID, dag::ARITH_GT, v, number(0.0));
    let same_sign = Expr::new(
        TY_BOOL_ID,
        E::Binary {
            opcode: OP_EQ_NE_CMP,
            mode: 0,
            left: positive(num.clone()),
            right: positive(den.clone()),
        },
    );
    let quotient = saturate(op(TY_NUMBER_ID, dag::ARITH_DIV, num, den));
    let bounded = branch(
        op(TY_BOOL_ID, dag::ARITH_GE, n.clone(), d.clone()),
        branch(same_sign, ratio(1.0), ratio(0.0)),
        quotient,
    );
    let valid = branch(
        finite(n),
        branch(finite(d.clone()), positive(d), bits(TY_BOOL_ID, 0)),
        bits(TY_BOOL_ID, 0),
    );
    crate::model::tokens::fold(branch(valid, bounded, fallback))
}
fn dimensional(ty: u16) -> bool {
    matches!(ty, TY_LENGTH_ID | TY_ANGLE_ID | TY_DURATION_ID)
}
fn interpolation_type(ty: u16) -> u16 {
    if dimensional(ty) { ty } else { TY_NUMBER_ID }
}
pub(super) fn constant(v: V, want: Option<u16>) -> Result<Expr> {
    Ok(match v {
        V::Bool(v) => bits(TY_BOOL_ID, v.into()),
        V::U64(v) => bits(TY_U64_ID, v),
        V::Int(n) => match want {
            Some(TY_NUMBER_ID | TY_RATIO_ID | TY_DURATION_ID | TY_ANGLE_ID) => {
                bits(want.ok_or(INVALID)?, (n as f64).to_bits())
            }
            Some(ty @ (TY_LENGTH_ID | TY_SIZE_SPEC_ID | TY_TRACK_SIZE_ID)) if n == 0 => {
                bits(ty, length_bits(LEN_TAG_PX, 0.))
            }
            Some(TY_U64_ID) => bits(TY_U64_ID, n as u64),
            _ => bits(TY_INT_ID, n as u64),
        },
        V::FloatBits(n) => bits(want.unwrap_or(TY_NUMBER_ID), n),
        V::Length {
            unit_tag,
            value_bits,
        } => {
            let ty = want.unwrap_or(if unit_tag == 2 {
                TY_SIZE_SPEC_ID
            } else {
                TY_LENGTH_ID
            });
            if !matches!(ty, TY_LENGTH_ID | TY_SIZE_SPEC_ID | TY_TRACK_SIZE_ID) {
                return Err(INVALID);
            }
            bits(ty, length_bits(unit_tag, f32::from_bits(value_bits)))
        }
        V::String(_) => Expr::new(
            TY_STRING_ID,
            E::Constant(Constant::String(v.into_string().ok_or(INVALID)?)),
        ),
        V::Color(_) | V::LinearColor(_) => Expr::new(
            TY_COLOR_ID,
            E::Constant(Constant::Color(
                v.as_linear_rgba().ok_or(INVALID)?.map(f32::to_bits),
            )),
        ),
        V::Null => bits(want.ok_or(INVALID)?, 0),
        _ => return Err(INVALID),
    })
}
enum ExprRequest {
    Skin(ExprId),
    Value(ExprId, Option<u16>, Option<usize>),
    Material(ExprId),
}
type EmitFrame<'s, 'c, 'a, 'u> =
    crate::hir::worklist::Frame<'s, 'c, Owner<'a, 'u>, ExprRequest, Result<Expr>>;
impl Owner<'_, '_> {
    pub(super) fn expr(&mut self, id: ExprId, want: Option<u16>) -> Result<Expr> {
        self.expr_with_split(id, want, None)
    }

    pub(super) fn expr_with_split(
        &mut self,
        id: ExprId,
        want: Option<u16>,
        split_owner: Option<usize>,
    ) -> Result<Expr> {
        self.emit_expr(ExprRequest::Value(id, want, split_owner))
    }
    pub(super) fn material_value(&mut self, id: ExprId) -> Result<Expr> {
        self.emit_expr(ExprRequest::Material(id))
    }
    fn emit_expr(&mut self, root: ExprRequest) -> Result<Expr> {
        let result =
            crate::hir::worklist::run(self, root, async |mut frame, request| match request {
                ExprRequest::Value(id, want, split) => {
                    match frame.expr_inner(id, want, split).await {
                        Ok(value) => match frame.coerce_expr(value, want) {
                            Ok(coerced) => Ok(coerced.at(frame.origin, id)),
                            Err(err) => {
                                frame.note_internal_error(id, "expression coercion", err);
                                Err(err)
                            }
                        },
                        Err(err) => {
                            frame.note_internal_error(id, "expression lowering", err);
                            Err(err)
                        }
                    }
                }
                ExprRequest::Skin(id) => match frame.emit_skin(id).await {
                    Ok(value) => Ok(value.at(frame.origin, id)),
                    Err(err) => {
                        frame.note_internal_error(id, "skin expression lowering", err);
                        Err(err)
                    }
                },
                ExprRequest::Material(id) => match frame.emit_material(id).await {
                    Ok(value) => Ok(value.at(frame.origin, id)),
                    Err(err) => {
                        frame.note_internal_error(id, "material expression lowering", err);
                        Err(err)
                    }
                },
            });
        self.image.builtin_folds = Default::default();
        result
    }

    fn coerce_expr(&self, value: Expr, want: Option<u16>) -> Result<Expr> {
        if want.map(crate::model::types::base) == Some(TY_NUMBER_ID)
            && matches!(value.ty, TY_INT_ID | TY_RATIO_ID)
        {
            return Ok(as_number(value));
        }
        if want.map(crate::model::types::base) == Some(TY_SIZE_SPEC_ID) && value.ty == TY_LENGTH_ID
        {
            return Ok(as_size(value));
        }
        Ok(value)
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn expr(&mut self, id: ExprId, want: Option<u16>) -> Result<Expr> {
        self.child(ExprRequest::Value(id, want, None)).await
    }
    async fn expr_inner(
        &mut self,
        id: ExprId,
        want: Option<u16>,
        split_owner: Option<usize>,
    ) -> Result<Expr> {
        let b = self.body;
        let id = sema::unwrap_group(b, id);
        let operand = self
            .typed_body(self.origin)
            .and_then(|body| body.operand_types.get(id.index()))
            .copied()
            .flatten();
        let want = match (b.exprs().get(id), operand) {
            (_, _) if want.map(crate::model::types::base) == Some(TY_LINE_HEIGHT_ID) => None,
            // Parse a percentage in its source domain before widening to the ABI slot.
            (
                Some(HirExpr::Literal(Literal::Length(_))),
                Some(sema::types::PrimitiveType::Ratio),
            ) => Some(TY_RATIO_ID),
            (
                Some(HirExpr::Literal(Literal::Int(n))),
                Some(
                    sema::types::PrimitiveType::Length
                    | sema::types::PrimitiveType::NonPercentLength,
                ),
            ) if b.text(*n) == Some("0") => Some(TY_LENGTH_ID),
            _ => want,
        };
        let inferred_enum = if want.is_none()
            && matches!(
                b.exprs().get(id),
                Some(HirExpr::DotMember { .. } | HirExpr::Match { .. } | HirExpr::Ternary { .. })
            ) {
            self.typed_body(self.origin)
                .and_then(|typed| {
                    let ty = typed.types.strip_option(typed.expr_type(id)?);
                    typed.types.is_enum(ty).then(|| (typed.types.clone(), ty))
                })
                .and_then(|(arena, ty)| {
                    let imported = self.resolver.types.import(&arena, ty, &BTreeMap::new());
                    self.projected_type(imported)
                })
        } else {
            None
        };
        let want = want
            .or(inferred_enum)
            .or_else(|| self.image.layouts.get(&(self.origin, id)).copied())
            .map(|t| t & !NULLABLE_TYPE_BIT);
        match *b.exprs().get(id).ok_or(INVALID)? {
            HirExpr::Block(block) => self.expr_block(block, want, split_owner).await,
            HirExpr::Literal(Literal::Int(n)) if want == Some(TY_NUMBER_ID) => self.expr_number(n),
            HirExpr::HandleRef(_) if self.defaults.is_some() => Err(INVALID),
            HirExpr::HandleRef(k) => self.expr_handle(k),
            HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))
                if matches!(
                    want,
                    Some(
                        TY_ASSET_ICON_ID
                            | TY_ASSET_IMAGE_ID
                            | TY_ASSET_CUE_ID
                            | TY_ASSET_FONT_ID
                            | TY_ASSET_CURSOR_ID
                    )
                ) =>
            {
                self.expr_asset(k, want)
            }
            HirExpr::FmtString(args) => self.expr_format(args).await,
            HirExpr::Match { input, arms } => self.expr_match(input, arms, want).await,
            HirExpr::Record(args) => self.expr_record(id, args, want).await,
            HirExpr::Tuple(args) if want.is_none() => self.expr_tuple(args).await,
            HirExpr::List(args) if want.is_none() => self.expr_infer_list(args).await,
            HirExpr::List(args) | HirExpr::Tuple(args) => self.expr_sequence(args, want).await,
            HirExpr::Field {
                base,
                field,
                optional,
                ..
            } => self.expr_field(id, base, field, optional).await,
            HirExpr::Index {
                base,
                index,
                optional,
            } => self.expr_index(base, index, optional).await,
            HirExpr::DotMember {
                name,
                args,
                has_argument_list: true,
            } if want.is_some() => self.expr_variant(id, name, args, want).await,
            HirExpr::Literal(Literal::Null) => Ok(bits(TY_NULL_LITERAL, 0)),
            HirExpr::Call { callee, args }
                if sema::body_path_string(b, callee).as_deref() == Some("t") =>
            {
                self.expr_translation(args).await
            }
            HirExpr::Call { callee, args } => self.expr_call(id, callee, args, want).await,
            HirExpr::TokenRef(segs, ns) => self.expr_token(segs, ns, want),
            HirExpr::Ident(_) | HirExpr::Path(_) | HirExpr::Specialized(_) => {
                self.expr_path(id, want).await
            }
            HirExpr::DotMember {
                name,
                has_argument_list: false,
                ..
            } if b.text(name) == Some("unbounded")
                && operand != Some(sema::types::PrimitiveType::UpperBound) =>
            {
                Err(INVALID)
            }
            HirExpr::DotMember {
                name,
                has_argument_list: false,
                ..
            } => self.expr_member(name, want),
            HirExpr::Literal(Literal::Length(n)) => self.expr_length(id, n, want),
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => self.expr_ternary(cond, then_expr, else_expr, want).await,
            HirExpr::Unary { op, expr } => self.expr_unary(op, expr, want).await,
            HirExpr::Binary { op, lhs, rhs } => self.expr_binary(op, lhs, rhs, want).await,
            _ => self.expr_constant(id, want),
        }
    }

    async fn expr_block(
        &mut self,
        block: Block,
        want: Option<u16>,
        split_owner: Option<usize>,
    ) -> Result<Expr> {
        let b = self.body;
        let parent = self.locals.clone();
        let mut tail = None;
        for &s in b.block(block).ok_or(INVALID)? {
            match s {
                HirStmt::Expr(e) => tail = Some(e),
                HirStmt::Declare(Declaration::Let, binding) => {
                    let mut name = None;
                    let mut value = None;
                    let mut hint = None;
                    for &field in b.block(binding).ok_or(INVALID)? {
                        match field {
                            HirStmt::Pattern(p) => {
                                if let Some(HirPattern::Bind(k)) = b.patterns().get(p) {
                                    name = b.text(*k);
                                }
                            }
                            HirStmt::Expr(e) => value = Some(e),
                            HirStmt::Type(t) => {
                                let origin = self.origin;
                                hint = self.annotation_hint(origin, b, t)
                            }
                            _ => {}
                        }
                    }
                    let value = value.ok_or(INVALID)?;
                    let mut v = self.expr(value, hint).await?;
                    let name = name.ok_or(INVALID)?;
                    // An inlined function has no template records of its own.
                    // Its let bindings must remain in the caller's expression.
                    if self.defaults.is_none()
                        && self.origin.local.kind != ItemKind::Fn
                        && self.kind == DagOwnerKind::AppComponent
                        && v.needs_split()
                    {
                        let slot = self.image.next_state;
                        self.image.next_state = slot.checked_add(1).ok_or(CAP)?;
                        let ty = v.ty;
                        if let Some(record) = split_owner {
                            // v1 evaluates these chunks in order in the declaration's
                            // scratch space, before its final result binding.
                            self.bind(record, "@split_let", v, Some(slot))?;
                        } else {
                            let record = self.start(Tag::Let, None);
                            self.binder(name)?;
                            self.bind(record, "let", v, Some(slot))?;
                            self.end(record)?;
                        }
                        v = Expr::new(
                            ty,
                            E::Load {
                                opcode: OP_LOAD_STATE,
                                a: slot,
                                b: 0,
                            },
                        );
                    }
                    self.locals.insert(name.to_owned(), v);
                }
                _ => return Err(INVALID),
            }
        }
        let value = self.expr(tail.ok_or(INVALID)?, want).await;
        self.locals = parent;
        value
    }
}

impl Owner<'_, '_> {
    fn expr_number(&mut self, n: Symbol) -> Result<Expr> {
        let b = self.body;
        let value = b
            .text(n)
            .ok_or(INVALID)?
            .replace('_', "")
            .parse::<f64>()
            .map_err(|_| INVALID)?;
        Ok(bits(TY_NUMBER_ID, value.to_bits()))
    }

    fn expr_handle(&mut self, k: Symbol) -> Result<Expr> {
        let b = self.body;
        Ok(bits(
            TY_U64_ID,
            blake3_64(b.text(k).ok_or(INVALID)?.as_bytes()),
        ))
    }

    fn expr_asset(&mut self, k: Symbol, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let asset_ty = want.ok_or(INVALID)?;
        let raw = sema::decode_literal_string(b.text(k).ok_or(INVALID)?).ok_or(INVALID)?;
        let pkg = self
            .resolver
            .universe
            .scope(self.origin.file)
            .ok_or(INVALID)?
            .package;
        self.asset_value(pkg, &raw, asset_ty)
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn expr_format(&mut self, args: Slice<HirArg>) -> Result<Expr> {
        let b = self.body;
        let mut parts = Vec::new();
        for &arg in args.get(b.args()).ok_or(INVALID)? {
            parts.push(match arg {
                HirArg::Interpolate(e, p) => (
                    self.expr(e, None).await?,
                    p.and_then(|k| b.text(k))
                        .map(|s| {
                            s.trim_start_matches([':', '.'])
                                .parse()
                                .map_err(|_| INVALID)
                        })
                        .transpose()?,
                ),
                HirArg::Text(k) => (
                    constant(V::String(b.text(k).ok_or(INVALID)?.into()), None)?,
                    None,
                ),
                HirArg::Escape(k) => {
                    let s = match b.text(k).ok_or(INVALID)? {
                        "{{" => "{".into(),
                        "}}" => "}".into(),
                        s => fret_syntax::decode_cooked_string_body(s).ok_or(INVALID)?,
                    };
                    (constant(V::String(s), None)?, None)
                }
                _ => return Err(INVALID),
            });
        }
        Ok(Expr::new(TY_STRING_ID, E::Format(parts)))
    }

    async fn expr_match(&mut self, input: ExprId, arms: Block, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let value = self.expr(input, None).await?;
        let mut choices = Vec::new();
        for &s in b.block(arms).ok_or(INVALID)? {
            let HirStmt::ValueArm(arm) = s else {
                return Err(INVALID);
            };
            let [HirStmt::Pattern(p), HirStmt::Expr(e)] = *b.block(arm).ok_or(INVALID)? else {
                return Err(INVALID);
            };
            let outer = self.locals.clone();
            let condition = self.pattern(p, &value)?;
            // A known null has no payload to project into a rejected arm.
            if value.ty == TY_NULL_LITERAL {
                let matches = crate::model::tokens::fold(condition);
                if crate::model::expr::scalar(&matches) == Some(0) {
                    self.locals = outer;
                    continue;
                }
                let result = self.expr(e, want).await;
                self.locals = outer;
                return result;
            }
            let arm = self.expr(e, want).await?;
            let arm = if want == Some(TY_TRACK_SIZE_ID) {
                as_track_size(arm)
            } else if want == Some(TY_SIZE_SPEC_ID) {
                as_size(arm)
            } else {
                arm
            };
            choices.push((condition, arm));
            self.locals = outer;
        }
        let (_, mut result) = choices.pop().ok_or(INVALID)?;
        for (cond, mut yes) in choices.into_iter().rev() {
            self.compatible_layers(&mut yes, &mut result)?;
            result = branch(cond, yes, result);
        }
        Ok(result)
    }

    async fn expr_record(
        &mut self,
        id: ExprId,
        args: Slice<HirArg>,
        want: Option<u16>,
    ) -> Result<Expr> {
        let b = self.body;
        let want = self
            .image
            .layouts
            .get(&(self.origin, id))
            .copied()
            .filter(|_| want == Some(TY_LENGTH_ID))
            .or(want);
        let args = args.get(b.args()).ok_or(INVALID)?;
        if let Some(ty) = want {
            return self.record(args, ty).await;
        }
        self.inline_record(args, false).await
    }

    async fn expr_tuple(&mut self, args: Slice<HirArg>) -> Result<Expr> {
        let b = self.body;
        let items = args.get(b.args()).ok_or(INVALID)?;
        let mut values = Vec::with_capacity(items.len());
        for &arg in items {
            let HirArg::Value(e) = arg else {
                return Err(INVALID);
            };
            values.push(self.expr(e, None).await?);
        }
        self.pack_tuple(values)
    }

    async fn expr_infer_list(&mut self, slice: Slice<HirArg>) -> Result<Expr> {
        let b = self.body;
        let args = slice.get(b.args()).ok_or(INVALID)?;
        let Some(HirArg::Value(e)) = args.first() else {
            return Err(INVALID);
        };
        let first = self.expr(*e, None).await?;
        let ty = self.image.types.list(first.ty).map_err(|_| CAP)?;
        self.expr_sequence(slice, Some(ty)).await
    }

    async fn expr_sequence(&mut self, args: Slice<HirArg>, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let ty = want.ok_or(INVALID)?;
        let mut slots = Vec::new();
        for (index, arg) in args.get(b.args()).ok_or(INVALID)?.iter().enumerate() {
            if let HirArg::Spread(e) = *arg {
                let E::Composite { slots: values } = self.expr(e, Some(ty)).await?.into_kind()
                else {
                    return Err(INVALID);
                };
                for (_, v) in values {
                    slots.push((short(slots.len())?, v));
                }
                continue;
            }
            let &HirArg::Value(e) = arg else {
                return Err(INVALID);
            };
            let hint = self
                .image
                .types
                .list_elem(ty)
                .or_else(|| self.image.types.get(ty)?.members.get(index).map(|m| m.1))
                .ok_or(INVALID)?;
            let mut val = self.expr(e, Some(hint)).await?;
            if hint == TY_TRACK_SIZE_ID {
                val = as_track_size(val);
            }
            slots.push((short(slots.len())?, val));
        }
        Ok(Expr::new(ty, E::Composite { slots }))
    }

    async fn expr_field(
        &mut self,
        id: ExprId,
        base: ExprId,
        field: Symbol,
        optional: bool,
    ) -> Result<Expr> {
        let owner = &mut **self;
        let b = owner.body;
        if let Some((name, mask)) = owner.guard_read(id) {
            return owner.style.watch(name.to_owned(), mask);
        }
        if let Some(&HirExpr::HandleRef(h)) = b.exprs().get(base)
            && let Some((slot, ty)) = owner
                .image
                .outputs
                .get_mut(&(owner.origin, b.text(h).ok_or(INVALID)?.to_owned()))
                .and_then(|m| m.get_mut(b.text(field)?))
        {
            if *slot == u16::MAX {
                *slot = owner.image.next_slot;
                owner.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
            }
            return Ok(Expr::new(
                *ty,
                E::Load {
                    opcode: OP_LOAD_PARAM,
                    a: *slot,
                    b: 0,
                },
            ));
        }
        if let Some(HirExpr::Ident(sym)) = b.exprs().get(base) {
            use fret_loader::schema::{AuthoringSchema, QueryRoot};
            let root = match b.text(*sym) {
                Some("scroll") => Some(QueryRoot::Scroll),
                Some("container") => Some(QueryRoot::Container),
                _ => None,
            };
            if let Some(root) = root {
                let input = AuthoringSchema::query_field(root, b.text(field).ok_or(INVALID)?)
                    .ok_or(INVALID)?;
                let opcode = if root == QueryRoot::Container {
                    OP_LOAD_CONTAINER
                } else if input.type_id() == TY_BOOL_ID {
                    OP_LOAD_SCROLL_CAN_SCROLL
                } else {
                    OP_LOAD_SCROLL_PROGRESS
                };
                return Ok(Expr::new(
                    input.type_id(),
                    E::Load {
                        opcode,
                        a: input.slot(),
                        b: 0,
                    },
                ));
            }
        }
        let receiver = self.expr(base, None).await?;
        let (index, ty) = self
            .image
            .types
            .field(receiver.ty, b.text(field).ok_or(INVALID)?)
            .ok_or(INVALID)?;
        Ok(Expr::new(
            ty | (receiver.ty & NULLABLE_TYPE_BIT),
            E::Field {
                receiver,
                index,
                optional,
            },
        ))
    }

    async fn expr_index(&mut self, base: ExprId, index: ExprId, optional: bool) -> Result<Expr> {
        let receiver = self.expr(base, None).await?;
        let ty = self.image.types.list_elem(receiver.ty).ok_or(INVALID)?
            | (receiver.ty & NULLABLE_TYPE_BIT);
        Ok(Expr::new(
            ty,
            E::Index {
                receiver,
                index: self.expr(index, Some(TY_INT_ID)).await?,
                optional,
            },
        ))
    }

    async fn expr_variant(
        &mut self,
        id: ExprId,
        name: Symbol,
        args: Slice<HirArg>,
        want: Option<u16>,
    ) -> Result<Expr> {
        let b = self.body;
        let ty = want.ok_or(INVALID)?;
        if let Some(&layout) = self.image.layouts.get(&(self.origin, id))
            && self
                .image
                .types
                .get(layout)
                .is_some_and(|n| n.kind == NominalTypeKind::Tuple)
        {
            let mut slots = vec![(
                0,
                bits(
                    TY_U64_ID,
                    blake3_64(b.text(name).ok_or(INVALID)?.as_bytes()),
                ),
            )];
            for arg in args.get(b.args()).ok_or(INVALID)? {
                let (HirArg::Value(e) | HirArg::Named(_, e)) = *arg else {
                    return Err(INVALID);
                };
                let expected = self
                    .image
                    .types
                    .get(layout)
                    .and_then(|t| t.members.get(slots.len()))
                    .map(|m| m.1);
                slots.push((short(slots.len())?, self.expr(e, expected).await?));
            }
            return Ok(Expr::new(layout, E::Composite { slots }));
        }
        let (variant, payload) = self
            .image
            .types
            .variant(ty, b.text(name).ok_or(INVALID)?)
            .ok_or(INVALID)?;
        let payload = match (payload, args.get(b.args()).ok_or(INVALID)?) {
            (None, []) => None,
            (Some(t), [HirArg::Value(e)]) => Some(self.expr(*e, Some(t)).await?),
            (Some(t), args) => Some(self.record(args, t).await?),
            _ => return Err(INVALID),
        };
        Ok(Expr::new(ty, E::Enum { variant, payload }))
    }

    async fn expr_translation(&mut self, args: Slice<HirArg>) -> Result<Expr> {
        let b = self.body;
        let [HirArg::Value(e), rest @ ..] = args.get(b.args()).ok_or(INVALID)? else {
            return Err(INVALID);
        };
        let origin = self.origin;
        let Some(key) = self
            .resolver
            .eval_const_expr(origin, b, *e, &BTreeMap::new(), None)
            .and_then(V::into_string)
        else {
            return Err(INVALID);
        };
        let pkg = self
            .resolver
            .universe
            .scope(self.origin.file)
            .ok_or(INVALID)?
            .package;
        let mode = if let Some(env) = self.defaults.as_deref_mut() {
            let index = short(env.i18n.len())?;
            env.i18n.push(key);
            index
        } else {
            *self.image.messages.get(&(pkg, key)).ok_or(INVALID)?
        };
        let (mut values, mut inline) = (None, None);
        for &arg in rest {
            let HirArg::Named(k, id) = arg else {
                return Err(INVALID);
            };
            match b.text(k) {
                Some("args") => values = Some(self.expr(id, None).await?),
                Some("inline") => inline = Some(self.expr(id, None).await?),
                _ => return Err(INVALID),
            }
        }
        if values.is_none() && inline.is_some() {
            values = Some(self.pack_tuple(Vec::new())?);
        }
        Ok(Expr::new(
            if inline.is_some() {
                TY_RICH_TEXT_ID
            } else {
                TY_STRING_ID
            },
            E::Apply {
                opcode: OP_LOAD_I18N,
                mode,
                args: values.into_iter().chain(inline).collect(),
            },
        ))
    }

    async fn expr_call(
        &mut self,
        id: ExprId,
        callee: ExprId,
        args: Slice<HirArg>,
        want: Option<u16>,
    ) -> Result<Expr> {
        let b = self.body;
        let name = sema::body_path_string(b, callee).ok_or(INVALID)?;
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &name)
            && sym.kind == ItemKind::Fn
        {
            return self
                .function(sym.owner, args.get(b.args()).ok_or(INVALID)?, want)
                .await;
        }
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &name)
            && sym.kind == ItemKind::Skin
        {
            let index = *self.image.skins.get(&sym.owner).ok_or(INVALID)?;
            let mut fields = vec![(0, bits(TY_U64_ID, index.into()))];
            let args = args.get(b.args()).ok_or(INVALID)?;
            if args.is_empty() {
                return Ok(bits(TY_U64_ID, index.into()));
            }
            let mut values = Vec::new();
            for (slot, _, e, ty) in self.skin_operands(sym.owner, args)? {
                values.push((slot, self.expr(e, Some(ty)).await?));
            }
            values.sort_by_key(|v| v.0);
            for (slot, value) in values {
                fields.push((short(fields.len())?, bits(TY_U64_ID, slot.into())));
                fields.push((short(fields.len())?, value));
            }
            return Ok(Expr::new(
                *self.image.layouts.get(&(self.origin, id)).ok_or(INVALID)?,
                E::Composite { slots: fields },
            ));
        }
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Some(ty) = want.or_else(|| {
                let sym = self
                    .resolver
                    .universe
                    .resolve(self.origin.file, owner_name)?;
                let id = self.resolver.resolve_nominal_decl(&sym, &[]).ok()?;
                self.projected_type(id)
            })
            && let Some((variant, payload)) = self.image.types.variant(ty, variant_name)
        {
            let payload = match (payload, args.get(b.args()).ok_or(INVALID)?) {
                (None, []) => None,
                (Some(t), [HirArg::Value(e)]) => Some(self.expr(*e, Some(t)).await?),
                (Some(t), args) => Some(self.record(args, t).await?),
                _ => return Err(INVALID),
            };
            return Ok(Expr::new(ty, E::Enum { variant, payload }));
        }
        if let Some(value) = self
            .builtin(&name, args.get(b.args()).ok_or(INVALID)?, want)
            .await?
        {
            return Ok(value);
        }
        self.expr_constant(id, want)
    }
}

impl Owner<'_, '_> {
    fn expr_token(&mut self, segs: Slice<Symbol>, ns: u16, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let names = segs.get(b.names()).ok_or(INVALID)?;
        let split = usize::from(ns).checked_add(1).ok_or(INVALID)?;
        let (head, tail) = names.split_at_checked(split).ok_or(INVALID)?;
        let schema = head
            .iter()
            .map(|&n| b.text(n).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("::");
        let key = tail
            .iter()
            .map(|&n| sema::token_key_segment(b.text(n).unwrap_or_default()))
            .collect::<String>();
        if matches!(schema.as_str(), "env" | "view") {
            use fret_loader::schema::QueryRoot;
            let root = if schema == "env" {
                QueryRoot::Env
            } else {
                QueryRoot::View
            };
            let value = crate::model::tokens::builtin_token(root, &key).ok_or(INVALID)?;
            if schema == "env" && key == ".color_scheme" && want != Some(TY_STRING_ID) {
                // v1 transports the host preference as nullable text.
                let ty = self
                    .image
                    .types
                    .prelude_enum("ColorScheme")
                    .map_err(|_| INVALID)?;
                let mut result = bits(TY_NULL_LITERAL, 0);
                for &name in fret_loader::schema::COLOR_SCHEME_CASES.iter().rev() {
                    let (variant, _) = self.image.types.variant(ty, name).ok_or(INVALID)?;
                    let test = Expr::new(
                        TY_BOOL_ID,
                        E::Binary {
                            opcode: OP_EQ_NE_CMP,
                            mode: 0,
                            left: value.clone(),
                            right: constant(V::String(name.into()), None)?,
                        },
                    );
                    result = branch(
                        test,
                        Expr::new(
                            ty,
                            E::Enum {
                                variant,
                                payload: None,
                            },
                        ),
                        result,
                    );
                }
                return Ok(result);
            }
            return Ok(value);
        }
        let owner = self
            .resolver
            .universe
            .resolve(self.origin.file, &schema)
            .ok_or(INVALID)?
            .owner;
        let projection = key.rsplit_once('.').filter(|(parent, _)| {
            !self.image.token_ids.contains_key(&(owner, key.clone()))
                && self
                    .image
                    .token_ids
                    .get(&(owner, (*parent).to_owned()))
                    .is_some_and(|&(_, _, ty)| Some(ty) == self.image.text_style_ty)
        });
        let key = projection.map_or_else(|| key.clone(), |(parent, _)| parent.to_owned());
        let (a, slot, ty) = if let Some(env) = self.defaults.as_deref_mut() {
            let table = env.inputs.tables.get(&owner.file).ok_or(INVALID)?;
            let schema = table.tokens.get(&owner).ok_or(INVALID)?;
            let slot = schema.slots.get(&key).ok_or(INVALID)?;
            let tid = self
                .resolver
                .types
                .import(&table.types, slot.ty, &BTreeMap::new());
            let ty = self
                .image
                .project(env.inputs, &self.resolver.types, tid, 0)?;
            let index = short(env.tokens.len())?;
            env.tokens.push((owner, schema.name.clone(), key));
            (crate::model::tokens::IMPORTED_SCHEMA_ID, index, ty)
        } else if let Some(&(a, slot, ty)) = self.image.token_ids.get(&(owner, key.clone())) {
            (a, slot, ty)
        } else if matches!(self.kind, DagOwnerKind::ModOverride | DagOwnerKind::ModSkin) {
            self.image.import_host_token(owner, &key)?
        } else {
            return Err(LoadError::TokenAbiMismatch);
        };
        let receiver = Expr::new(
            ty,
            E::Load {
                opcode: OP_LOAD_TOKEN,
                a,
                b: slot,
            },
        );
        if let Some((_, member)) = projection {
            let (index, ty) = self.image.types.field(ty, member).ok_or(INVALID)?;
            Ok(Expr::new(
                ty,
                E::Field {
                    receiver,
                    index,
                    optional: false,
                },
            ))
        } else {
            Ok(receiver)
        }
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn declaration_value(
        &mut self,
        origin: OwnerId,
        id: ExprId,
        want: Option<u16>,
    ) -> Result<Expr> {
        let (_, _, body) = self.resolver.universe.body(origin).ok_or(INVALID)?;
        let caller = self.enter_owner(origin, body);
        let result = self.expr(id, want).await;
        self.resume_owner(caller);
        result
    }
    async fn expr_path(&mut self, id: ExprId, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let name = sema::body_path_string(b, id).ok_or(INVALID)?;
        if let Some(local) = self.locals.get(&name) {
            return Ok(local.clone());
        }
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &name)
            && matches!(
                sym.kind,
                ItemKind::Extern | ItemKind::State | ItemKind::Computed | ItemKind::Context
            )
            && let Some(env) = self.defaults.as_deref_mut()
        {
            let opcode = match sym.kind {
                ItemKind::Extern => OP_LOAD_EXTERN,
                ItemKind::Context => OP_LOAD_CONTEXT,
                _ => OP_LOAD_STATE,
            };
            let a = short(env.globals.len())?;
            env.globals
                .push((sym.owner, sym.bus_member.unwrap_or(sym.name)));
            return Ok(Expr::new(
                want.unwrap_or(TY_INT_ID),
                E::Load { opcode, a, b: 0 },
            ));
        }
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &name)
            && let Some(expr) = self.image.globals.get(&(sym.owner, sym.bus_member.clone()))
        {
            return Ok(expr.clone());
        }
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &name)
            && matches!(
                sym.kind,
                ItemKind::Keyframes | ItemKind::Tokens | ItemKind::Theme
            )
        {
            return Ok(bits(TY_U64_ID, blake3_64(sym.name.as_bytes())));
        }
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &name)
            && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
            && let Some((_, _, body)) = self.resolver.universe.body(sym.owner)
        {
            let fields = body.block(body.root().fields).ok_or(INVALID)?;
            let ty = fields.iter().find_map(|s| match *s {
                HirStmt::Type(t) => self.annotation_hint(sym.owner, body, t),
                _ => None,
            });
            let expr = fields.iter().find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            });
            if let (
                Some(
                    ty @ (TY_ASSET_CUE_ID | TY_ASSET_ICON_ID | TY_ASSET_IMAGE_ID
                    | TY_ASSET_CURSOR_ID | TY_ASSET_FONT_ID),
                ),
                Some(e),
            ) = (ty, expr)
                && let Some(path) = self
                    .resolver
                    .eval_const_expr(sym.owner, body, e, &BTreeMap::new(), None)
                    .and_then(V::into_string)
            {
                return self.asset_value(sym.package, &path, ty);
            }
            if let Some(e) = expr {
                let target_ty = ty.or(want);
                let key = (sym.owner, target_ty);
                let value = if let Some(v) = self.image.declaration_results.get(&key) {
                    v.clone()
                } else {
                    if !self.image.active_functions.insert(sym.owner) {
                        return Err(INVALID);
                    }
                    let value = self.declaration_value(sym.owner, e, target_ty).await;
                    self.image.active_functions.remove(&sym.owner);
                    let value = crate::model::tokens::fold(value?);
                    self.image.declaration_results.insert(key, value.clone());
                    value
                };
                return Ok(
                    if want.map(crate::model::types::base) == Some(TY_SIZE_SPEC_ID)
                        && value.ty == TY_LENGTH_ID
                    {
                        as_size(value)
                    } else {
                        value
                    },
                );
            }
        }

        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &name)
            && let Some(&index) = self.image.skins.get(&sym.owner)
        {
            return Ok(bits(TY_U64_ID, index.into()));
        }
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Some(ty) = want.or_else(|| {
                let sym = self
                    .resolver
                    .universe
                    .resolve(self.origin.file, owner_name)?;
                let id = self.resolver.resolve_nominal_decl(&sym, &[]).ok()?;
                self.projected_type(id)
            })
            && let Some((variant, None)) = self.image.types.variant(ty, variant_name)
        {
            return Ok(Expr::new(
                ty,
                E::Enum {
                    variant,
                    payload: None,
                },
            ));
        }
        self.expr_constant(id, want)
    }
}

impl Owner<'_, '_> {
    fn expr_member(&mut self, name: Symbol, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let name = b.text(name).ok_or(INVALID)?;
        if let Some(ty) = want
            && let Some((variant, None)) = self.image.types.variant(ty, name)
        {
            return Ok(Expr::new(
                ty,
                E::Enum {
                    variant,
                    payload: None,
                },
            ));
        }
        if name == "transparent" && want.is_none_or(|t| crate::model::types::base(t) == TY_COLOR_ID)
        {
            return Ok(Expr::new(TY_COLOR_ID, E::Constant(Constant::Color([0; 4]))));
        }
        if let Some(value) = crate::model::tokens::preference_predicate(name) {
            return Ok(value);
        }
        if want != Some(TY_U64_ID)
            && let Some(mask) = guards::mask(name)
        {
            return Ok(guards::pseudo(mask));
        }
        if name == "unbounded" && want != Some(TY_SIZE_SPEC_ID) {
            return Ok(bits(TY_NULL_LITERAL, 0));
        }
        if name == "fit" && want == Some(TY_TRACK_SIZE_ID) {
            return Ok(bits(TY_TRACK_SIZE_ID, length_bits(1, 0.)));
        }
        if want == Some(TY_SIZE_SPEC_ID) {
            return Ok(bits(
                TY_SIZE_SPEC_ID,
                match name {
                    "auto" => 0,
                    "fill" => length_bits(2, 1.),
                    "fit" => length_bits(1, 0.),
                    "split_lead" => length_bits(7, 0.),
                    "unbounded" => length_bits(8, 0.),
                    _ => return Err(INVALID),
                },
            ));
        }
        Ok(bits(TY_U64_ID, blake3_64(name.as_bytes())))
    }

    fn expr_length(&mut self, id: ExprId, n: Symbol, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let raw = b.text(n).ok_or(INVALID)?;
        let (_, unit) = sema::split_numeric(raw).ok_or(INVALID)?;
        let want = match unit {
            "ms" | "s" => Some(TY_DURATION_ID),
            "deg" | "rad" | "turn" => Some(TY_ANGLE_ID),
            "x" => Some(TY_RATIO_SCALE_ID),
            _ => want,
        };
        let source = (want == Some(TY_RATIO_ID)).then(|| {
            self.resolver
                .types
                .primitive(sema::types::PrimitiveType::Ratio)
        });
        let v = self
            .resolver
            .eval_const_expr(self.origin, b, id, &BTreeMap::new(), source)
            .ok_or(INVALID)?;
        constant(v, want)
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn expr_ternary(
        &mut self,
        cond: ExprId,
        then_expr: ExprId,
        else_expr: ExprId,
        want: Option<u16>,
    ) -> Result<Expr> {
        let test = self.expr(cond, Some(TY_BOOL_ID)).await?;
        let hint = want;
        let mut yes = self.expr(then_expr, hint).await?;
        let mut no = self.expr(else_expr, hint).await?;
        if want == Some(TY_TRACK_SIZE_ID) {
            yes = as_track_size(yes);
            no = as_track_size(no);
        } else if want == Some(TY_SIZE_SPEC_ID)
            || yes.ty == TY_SIZE_SPEC_ID
            || no.ty == TY_SIZE_SPEC_ID
        {
            yes = as_size(yes);
            no = as_size(no);
        }
        self.compatible_layers(&mut yes, &mut no)?;
        Ok(branch(test, yes, no))
    }

    async fn expr_unary(&mut self, op: UnaryOp, expr: ExprId, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let expr = sema::unwrap_group(b, expr);
        // The positive magnitude of i64::MIN cannot be lowered as an Int.
        if op == UnaryOp::Negate
            && let Some(HirExpr::Literal(Literal::Int(k))) = b.exprs().get(expr)
            && b.text(*k).is_some_and(|raw| {
                raw.replace('_', "").parse::<u64>() == Ok(i64::MIN.unsigned_abs())
            })
        {
            return constant(V::Int(i64::MIN), want);
        }
        let value = self.expr(expr, want).await?;
        let mode = if op == UnaryOp::Not {
            dag::ARITH_NOT
        } else {
            dag::ARITH_NEG
        };
        if let Some(n) = crate::model::tokens::fold_unary(mode, &value) {
            return Ok(bits(value.ty, n));
        }
        Ok(Expr::new(
            value.ty,
            E::Unary {
                opcode: OP_PURE_ARITH,
                mode,
                value,
            },
        ))
    }

    async fn expr_binary(
        &mut self,
        op: Op,
        lhs: ExprId,
        rhs: ExprId,
        want: Option<u16>,
    ) -> Result<Expr> {
        let b = self.body;
        let text_comparison = matches!(op, Op::Equal | Op::NotEqual)
            && matches!(
                b.exprs().get(sema::unwrap_group(b, rhs)),
                Some(HirExpr::Literal(Literal::Str(_)))
            );
        let hint = if matches!(op, Op::Add | Op::Subtract)
            && matches!(want, Some(TY_LENGTH_ID | TY_SIZE_SPEC_ID))
        {
            Some(TY_LENGTH_ID)
        } else {
            text_comparison.then_some(TY_STRING_ID)
        };
        let mut l = self.expr(lhs, hint).await?;
        let hint = match op {
            Op::Divide | Op::Multiply => None,
            Op::Coalesce | Op::Equal | Op::NotEqual => {
                (l.ty != TY_NULL_LITERAL).then_some(l.ty & !NULLABLE_TYPE_BIT)
            }
            _ if l.ty == TY_INT_ID => None,
            _ => Some(l.ty),
        };
        let hint = if op == Op::Coalesce && l.ty == TY_NULL_LITERAL {
            sema::body_path_string(b, lhs)
                .and_then(|name| self.resolver.universe.resolve(self.origin.file, &name))
                .and_then(|s| {
                    let (_, _, body) = self.resolver.universe.body(s.owner)?;
                    body.block(body.root().fields)?
                        .iter()
                        .find_map(|st| match *st {
                            HirStmt::Type(t) => self
                                .annotation_hint(s.owner, body, t)
                                .map(crate::model::types::base),
                            _ => None,
                        })
                })
                .or(want)
        } else {
            hint
        };
        let mut r = self.expr(rhs, hint).await?;
        if op == Op::Coalesce && l.ty == TY_NULL_LITERAL {
            return Ok(r);
        }
        if matches!(op, Op::Equal | Op::NotEqual)
            && l.ty & !NULLABLE_TYPE_BIT == TY_U64_ID
            && r.ty == TY_INT_ID
            && matches!(r.kind, E::Constant(_))
        {
            r.ty = TY_U64_ID;
        }
        if matches!(op, Op::Divide | Op::Multiply) && (l.ty == TY_LENGTH_ID || r.ty == TY_LENGTH_ID)
        {
            for v in [&mut l, &mut r] {
                if v.ty == TY_RATIO_ID {
                    *v = crate::model::tokens::fold(Expr::new(
                        TY_NUMBER_ID,
                        E::Unary {
                            opcode: OP_PURE_ARITH,
                            mode: dag::ARITH_NUMBER,
                            value: v.clone(),
                        },
                    ));
                }
            }
        }
        let mode = match op {
            Op::And => return Ok(branch(l, r, bits(TY_BOOL_ID, 0))),
            Op::Or => return Ok(branch(l, bits(TY_BOOL_ID, 1), r)),
            Op::Add => dag::ARITH_ADD,
            Op::Subtract => dag::ARITH_SUB,
            Op::Multiply => dag::ARITH_MUL,
            Op::Divide => dag::ARITH_DIV,
            Op::Remainder => dag::ARITH_REM,
            Op::Equal => 0,
            Op::NotEqual => 1,
            Op::Less => dag::ARITH_LT,
            Op::Greater => dag::ARITH_GT,
            Op::LessEqual => dag::ARITH_LE,
            Op::GreaterEqual => dag::ARITH_GE,
            Op::Coalesce => {
                return Ok(Expr::new(
                    if r.ty == TY_NULL_LITERAL { l.ty } else { r.ty },
                    E::Coalesce { left: l, right: r },
                ));
            }
        };
        let opcode = if matches!(op, Op::Equal | Op::NotEqual) {
            OP_EQ_NE_CMP
        } else {
            OP_PURE_ARITH
        };
        let ty = if matches!(
            op,
            Op::Equal | Op::NotEqual | Op::Greater | Op::Less | Op::GreaterEqual | Op::LessEqual
        ) {
            TY_BOOL_ID
        } else if matches!(l.ty, TY_NUMBER_ID | TY_RATIO_ID | TY_INT_ID)
            && matches!(r.ty, TY_NUMBER_ID | TY_RATIO_ID | TY_INT_ID)
        {
            if l.ty == TY_INT_ID && r.ty == TY_INT_ID && op != Op::Divide {
                TY_INT_ID
            } else {
                TY_NUMBER_ID
            }
        } else if op == Op::Divide && l.ty == r.ty && l.ty != TY_U64_ID {
            TY_NUMBER_ID
        } else if matches!(l.ty, TY_NUMBER_ID | TY_RATIO_ID | TY_INT_ID) {
            r.ty
        } else {
            l.ty
        };
        // Fold direct scalar arithmetic before ABI budgets apply.
        // Null comparisons stay on the encoder path.
        if opcode == OP_PURE_ARITH
            && matches!(
                ty,
                TY_INT_ID
                    | TY_U64_ID
                    | TY_BOOL_ID
                    | TY_NUMBER_ID
                    | TY_RATIO_ID
                    | TY_ANGLE_ID
                    | TY_DURATION_ID
                    | TY_LENGTH_ID
            )
            && matches!(
                l.ty,
                TY_INT_ID
                    | TY_U64_ID
                    | TY_BOOL_ID
                    | TY_NUMBER_ID
                    | TY_RATIO_ID
                    | TY_ANGLE_ID
                    | TY_DURATION_ID
                    | TY_LENGTH_ID
            )
            && matches!(
                r.ty,
                TY_INT_ID
                    | TY_U64_ID
                    | TY_BOOL_ID
                    | TY_NUMBER_ID
                    | TY_RATIO_ID
                    | TY_ANGLE_ID
                    | TY_DURATION_ID
                    | TY_LENGTH_ID
            )
            && let Some(n) = crate::model::tokens::fold_binary(ty, opcode, mode, &l, &r)
        {
            return Ok(bits(ty, n));
        }
        Ok(Expr::new(
            ty,
            E::Binary {
                opcode,
                mode,
                left: l,
                right: r,
            },
        ))
    }
}

impl Owner<'_, '_> {
    fn expr_constant(&mut self, id: ExprId, want: Option<u16>) -> Result<Expr> {
        let b = self.body;
        constant(
            self.resolver
                .eval_const_expr(self.origin, b, id, &BTreeMap::new(), None)
                .ok_or_else(|| {
                    if let Some(name) = sema::body_path_string(b, id) {
                        let u = self.resolver.universe;
                        let span = u
                            .snapshot(self.origin.file)
                            .and_then(|snap| sema::checked_span(snap, self.origin, id));
                        self.image.diagnostic = Some(CompilerDiagnostic::error(
                            "E202",
                            u.path(self.origin.file),
                            span,
                            format!("unresolved value `{name}`"),
                        ));
                    }
                    INVALID
                })?,
            want,
        )
    }
}
impl Owner<'_, '_> {
    pub(super) fn declared_expr(&mut self, origin: OwnerId, e: ExprId, ty: u16) -> Result<Expr> {
        self.declared_expr_opt(origin, e, Some(ty))
    }

    pub(super) fn declared_expr_opt(
        &mut self,
        origin: OwnerId,
        e: ExprId,
        ty: Option<u16>,
    ) -> Result<Expr> {
        let (_, _, body) = self.resolver.universe.body(origin).ok_or(INVALID)?;
        let caller = self.enter_owner(origin, body);
        let result = self.expr(e, ty);
        self.resume_owner(caller);
        result
    }

    // A single layer and a list can share a conditional. Project named records
    // into the same six-field layout as literals before merging the branches.
    pub(super) fn shadow_layers(
        &mut self,
        value: Expr,
        list_ty: u16,
        layer_ty: u16,
    ) -> Result<Expr> {
        let Some(elem) = self.image.types.list_elem(value.ty) else {
            return Ok(Expr::new(
                list_ty,
                E::Composite {
                    slots: vec![(0, value)],
                },
            ));
        };
        let value = if crate::model::types::optional(value.ty) {
            let ty = value.ty & !NULLABLE_TYPE_BIT;
            Expr::new(
                ty,
                E::Coalesce {
                    left: value,
                    right: Expr::new(ty, E::Composite { slots: Vec::new() }),
                },
            )
        } else {
            value
        };
        let mut slots = Vec::new();
        let members = self
            .image
            .types
            .get(layer_ty)
            .ok_or(INVALID)?
            .members
            .clone();
        let len = Expr::new(
            TY_INT_ID,
            E::Unary {
                opcode: OP_LIST_LEN,
                mode: 0,
                value: value.clone(),
            },
        );
        for i in 0..4u16 {
            let index = bits(TY_INT_ID, u64::from(i));
            let exists = Expr::new(
                TY_BOOL_ID,
                E::Binary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_GT,
                    left: len.clone(),
                    right: index.clone(),
                },
            );
            let receiver = Expr::new(
                elem,
                E::Index {
                    receiver: value.clone(),
                    index,
                    optional: false,
                },
            );
            let mut fields = Vec::new();
            for (idx, (name, t)) in members.iter().enumerate() {
                let field = if let Some((n, ty)) = self.image.types.field(elem, name) {
                    Expr::new(
                        ty,
                        E::Field {
                            receiver: receiver.clone(),
                            index: n,
                            optional: false,
                        },
                    )
                } else if *t == TY_BOOL_ID {
                    bits(*t, 0)
                } else if *t == TY_LENGTH_ID {
                    bits(*t, length_bits(LEN_TAG_PX, 0.))
                } else {
                    return Err(INVALID);
                };
                fields.push((short(idx)?, field));
            }
            let layer = Expr::new(layer_ty, E::Composite { slots: fields });
            slots.push((i, branch(exists, layer, bits(TY_NULL_LITERAL, 0))));
        }
        Ok(Expr::new(list_ty, E::Composite { slots }))
    }

    fn compatible_layers(&mut self, yes: &mut Expr, no: &mut Expr) -> Result<()> {
        if yes.ty == no.ty || yes.ty == TY_NULL_LITERAL || no.ty == TY_NULL_LITERAL {
            return Ok(());
        }
        for target in [yes.ty, no.ty] {
            if let Some(elem) = self.image.types.list_elem(target)
                && elem & NULLABLE_TYPE_BIT != 0
                && self.image.types.field(elem, "blur").is_some()
                && self.image.types.field(elem, "inset").is_some()
            {
                let other = if yes.ty == target { &*no } else { &*yes };
                let layers =
                    self.shadow_layers(other.clone(), target, elem & !NULLABLE_TYPE_BIT)?;
                if yes.ty == target {
                    *no = layers;
                } else {
                    *yes = layers;
                }
                break;
            }
        }
        Ok(())
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn inline_record(&mut self, args: &[HirArg], material: bool) -> Result<Expr> {
        let mut evaluated = Vec::with_capacity(args.len());
        for &arg in args {
            if let HirArg::Spread(e) = arg
                && !material
            {
                let source = self.expr(e, None).await?;
                let fields = &self.image.types.get(source.ty).ok_or(INVALID)?.members;
                for (index, (name, ty)) in fields.iter().enumerate() {
                    evaluated.retain(|(k, _)| k != name);
                    evaluated.push((
                        name.clone(),
                        Expr::new(
                            *ty,
                            E::Field {
                                receiver: source.clone(),
                                index: short(index)?,
                                optional: false,
                            },
                        ),
                    ));
                }
                continue;
            }
            let HirArg::Named(k, e) = arg else {
                return Err(INVALID);
            };
            let name = self.body.text(k).ok_or(INVALID)?.to_owned();
            // Shader field names do not carry native property type hints.
            let val = if material {
                self.child(ExprRequest::Material(e)).await?
            } else {
                let hint = match name.as_str() {
                    "cols" | "rows" => None,
                    "src" => Some(TY_ASSET_IMAGE_ID),
                    "tint" | "color" => Some(TY_COLOR_ID),
                    _ => property_type(&name),
                };
                self.expr(e, hint).await?
            };
            evaluated.retain(|(k, _)| k != &name);
            evaluated.push((name, val));
        }
        evaluated.sort_by(|a, b| a.0.cmp(&b.0));
        let members: Vec<(String, u16)> =
            evaluated.iter().map(|(n, v)| (n.clone(), v.ty)).collect();
        let ty = self
            .image
            .types
            .anonymous(NominalTypeKind::Struct, members)
            .map_err(|_| CAP)?;
        let slots = evaluated
            .into_iter()
            .enumerate()
            .map(|(idx, (_, v))| Ok((short(idx)?, v)))
            .collect::<Result<Vec<_>>>()?;
        Ok(Expr::new(ty, E::Composite { slots }))
    }
}

impl Owner<'_, '_> {
    /// Project only the requested atomic value through ternary and match arms.
    /// Missing fields in the canonical border layout are null placeholders.
    pub(super) fn border_field(&self, value: &Expr, name: &str) -> Result<Expr> {
        let project = |node: &Expr| {
            let Some((index, ty)) = self.image.types.field(node.ty, name) else {
                return Ok(bits(TY_NULL_LITERAL, 0));
            };
            if let E::Composite { slots } = &node.kind {
                return slots
                    .iter()
                    .find(|(i, _)| *i == index)
                    .map(|(_, field)| field.clone())
                    .ok_or(INVALID);
            }
            Ok(Expr::new(
                ty,
                E::Field {
                    receiver: node.clone(),
                    index,
                    optional: false,
                },
            ))
        };
        if !matches!(value.kind, E::Branch { .. }) {
            return project(value);
        }
        value.map_branches(
            |node| match node.kind {
                E::Branch { .. } => Ok(None),
                _ => project(node).map(Some),
            },
            |condition, yes, no| Ok(branch(condition, yes, no)),
        )
    }

    fn pack_insets(ty: u16, slots: [Option<Expr>; 4]) -> Result<Expr> {
        let slots = slots
            .into_iter()
            .enumerate()
            .map(|(i, v)| {
                (
                    i as u16,
                    v.unwrap_or_else(|| bits(TY_LENGTH_ID, length_bits(LEN_TAG_PX, 0.))),
                )
            })
            .collect();
        Ok(Expr::new(ty, E::Composite { slots }))
    }
    pub(super) fn normalize_insets(
        &mut self,
        key: &str,
        site: Option<ExprId>,
        value: Expr,
    ) -> Result<Expr> {
        if matches!(value.ty, TY_LENGTH_ID | TY_NULL_LITERAL) {
            return Ok(value);
        }
        let ty = self.image.record_layout(key, Vec::new())?;
        if ty == value.ty {
            return Ok(value);
        }
        if let Some(source) = self.inset_source(site) {
            return self.expr(source, Some(ty));
        }
        value.map_branches(
            |node| {
                if matches!(node.ty, TY_LENGTH_ID | TY_NULL_LITERAL) || node.ty == ty {
                    return Ok(Some(node.clone()));
                }
                if matches!(node.kind, E::Branch { .. }) {
                    return Ok(None);
                }
                let mut slots = Default::default();
                let source = if node.id() == value.id() { site } else { None };
                self.project_insets(source, node.clone(), &mut slots)?;
                Self::pack_insets(ty, slots).map(Some)
            },
            |condition, yes, no| Ok(branch(condition, yes, no)),
        )
    }

    fn inset_source(&self, site: Option<ExprId>) -> Option<ExprId> {
        self.typed_body(self.origin)?
            .inset_sources
            .get(&site?)
            .copied()
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn spread_insets(
        &mut self,
        site: Option<ExprId>,
        value: Expr,
        slots: &mut [Option<Expr>; 4],
    ) -> Result<()> {
        let shape = self.image.types.get(value.ty).ok_or(INVALID)?;
        if let Some(source) = self.inset_source(site) {
            // Canonical padding has four slots, but an omitted edge in a
            // spread must leave an earlier segment untouched.
            let mut present = [false; 4];
            for (name, _) in &shape.members {
                for &slot in fret_loader::schema::BuiltinProp::inset_slots(name).ok_or(INVALID)? {
                    *present.get_mut(slot).ok_or(INVALID)? = true;
                }
            }
            let ty = self.image.record_layout("pad", Vec::new())?;
            let canonical = self.expr(source, Some(ty)).await?;
            for (index, (slot, present)) in slots.iter_mut().zip(present).enumerate() {
                if present {
                    *slot = Some(Expr::new(
                        TY_LENGTH_ID,
                        E::Field {
                            receiver: canonical.clone(),
                            index: short(index)?,
                            optional: false,
                        },
                    ));
                }
            }
            return Ok(());
        }
        self.project_insets(site, value, slots)
    }
}

impl Owner<'_, '_> {
    fn project_insets(
        &self,
        site: Option<ExprId>,
        value: Expr,
        slots: &mut [Option<Expr>; 4],
    ) -> Result<()> {
        let shape = self.image.types.get(value.ty).ok_or(INVALID)?;
        let selected = site.and_then(|id| self.typed_body(self.origin)?.inset_fields.get(&id));
        let mut segment = sema::InsetSegment::default();
        for (i, (name, t)) in shape.members.iter().enumerate() {
            let index = short(i)?;
            let project = || {
                Expr::new(
                    *t,
                    E::Field {
                        receiver: value.clone(),
                        index,
                        optional: false,
                    },
                )
            };
            if let Some(fields) = selected {
                for (slot, &key) in slots.iter_mut().zip(fields) {
                    if key.and_then(|k| self.body.text(k)) == Some(name.as_str()) {
                        *slot = Some(project());
                    }
                }
            } else {
                segment
                    .write(name, |slot| {
                        *slots.get_mut(slot)? = Some(project());
                        Some(())
                    })
                    .ok_or(INVALID)?;
            }
        }
        Ok(())
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn record(&mut self, args: &[HirArg], ty: u16) -> Result<Expr> {
        if !self.image.origins.contains_key(&ty)
            && self
                .image
                .types
                .get(ty)
                .ok_or(INVALID)?
                .members
                .iter()
                .map(|m| m.0.as_str())
                .eq(["bottom", "end", "start", "top"])
        {
            let mut slots: [Option<Expr>; 4] = Default::default();
            let mut segment = sema::InsetSegment::default();
            for &arg in args {
                match arg {
                    HirArg::Named(k, e) => {
                        let value = self.expr(e, Some(TY_LENGTH_ID)).await?;
                        segment
                            .write(self.body.text(k).ok_or(INVALID)?, |slot| {
                                *slots.get_mut(slot)? = Some(value.clone());
                                Some(())
                            })
                            .ok_or(INVALID)?;
                    }
                    HirArg::Spread(e) => {
                        let value = self.expr(e, None).await?;
                        self.spread_insets(Some(e), value, &mut slots).await?;
                        segment = Default::default();
                    }
                    _ => return Err(INVALID),
                }
            }
            return Owner::pack_insets(ty, slots);
        }
        let mut fields = BTreeMap::new();
        let mut spread = BTreeMap::new();
        for &arg in args {
            match arg {
                HirArg::Named(k, e) => {
                    fields.insert(self.body.text(k).ok_or(INVALID)?, e);
                }
                HirArg::Spread(e) => {
                    let value = self.expr(e, None).await?;
                    let shape = self
                        .image
                        .types
                        .get(value.ty)
                        .filter(|s| {
                            s.kind == NominalTypeKind::Struct
                                && !crate::model::types::optional(value.ty)
                        })
                        .ok_or(INVALID)?;
                    for (idx, (name, ty)) in shape.members.iter().enumerate() {
                        fields.remove(name.as_str());
                        spread.insert(
                            name.clone(),
                            Expr::new(
                                *ty,
                                E::Field {
                                    receiver: value.clone(),
                                    index: short(idx)?,
                                    optional: false,
                                },
                            ),
                        );
                    }
                }
                _ => return Err(INVALID),
            }
        }
        // v1 interns the canonical text style when completing a contextual record.
        let text_style = self.image.types.text_style().map_err(|_| CAP)? == ty;
        let nominal = self.image.types.get(ty).ok_or(INVALID)?;
        let anonymous = !self.image.origins.contains_key(&ty);
        let split = anonymous && nominal.members.iter().any(|m| m.0 == "max_split");
        let shadow = nominal.members.iter().any(|(name, _)| name == "blur");
        let mut slots = Vec::new();
        for (idx, (name, t)) in nominal.members.clone().into_iter().enumerate() {
            let value = if let Some(e) =
                fields
                    .remove(name.as_str())
                    .or_else(|| match name.as_str() {
                        "max_split" if split => fields.remove("max"),
                        "min_split" if split => fields.remove("min"),
                        "x" if shadow => fields.remove("offset_x"),
                        "y" if shadow => fields.remove("offset_y"),
                        _ => None,
                    }) {
                self.expr(e, Some(t)).await?
            } else if let Some(value) = spread.remove(&name) {
                value
            } else if split && t == TY_RATIO_ID {
                bits(t, 0.5_f64.to_bits())
            } else if split {
                bits(
                    t,
                    length_bits(LEN_TAG_PX, if name == "max_split" { f32::MAX } else { 0. }),
                )
            } else if shadow && t == TY_COLOR_ID && !self.image.origins.contains_key(&ty) {
                Expr::new(
                    t,
                    E::Constant(Constant::Color([0, 0, 0, 1.0_f32.to_bits()])),
                )
            } else if shadow && t == TY_LENGTH_ID && !self.image.origins.contains_key(&ty) {
                bits(TY_LENGTH_ID, length_bits(LEN_TAG_PX, 0.))
            } else if shadow
                && name == "inset"
                && t == TY_BOOL_ID
                && !self.image.origins.contains_key(&ty)
            {
                bits(TY_BOOL_ID, 0)
            } else if t & NULLABLE_TYPE_BIT != 0 && !self.image.origins.contains_key(&ty) {
                bits(TY_NULL_LITERAL, 0)
            } else if text_style {
                continue;
            } else {
                let origin = *self.image.origins.get(&ty).ok_or(INVALID)?;
                let (_, _, b) = self.resolver.universe.body(origin).ok_or(INVALID)?;
                let block = b
                    .block(b.root().fields)
                    .ok_or(INVALID)?
                    .iter()
                    .filter_map(|s| {
                        if let HirStmt::Declare(Declaration::Field, block) = *s {
                            Some(block)
                        } else {
                            None
                        }
                    })
                    .nth(idx)
                    .ok_or(INVALID)?;
                let e = b
                    .block(block)
                    .ok_or(INVALID)?
                    .iter()
                    .find_map(|s| {
                        if let HirStmt::Expr(e) = *s {
                            Some(e)
                        } else {
                            None
                        }
                    })
                    .ok_or(INVALID)?;
                self.declaration_value(origin, e, Some(t)).await?
            };
            slots.push((short(idx)?, value));
        }
        if !fields.is_empty() {
            return Err(INVALID);
        }
        Ok(Expr::new(ty, E::Composite { slots }))
    }
}

impl Owner<'_, '_> {
    pub(super) fn pattern(&mut self, p: Handle<HirPattern>, value: &Expr) -> Result<Expr> {
        crate::hir::worklist::run(self, (p, None::<Expr>), async |mut frame, (p, subject)| {
            let value = subject.as_ref().unwrap_or(value);
            if value.ty == TY_NULL_LITERAL {
                match frame.body.patterns().get(p).ok_or(INVALID)? {
                    HirPattern::Literal(Literal::Null, _) => return Ok(bits(TY_BOOL_ID, 1)),
                    HirPattern::Literal(..) | HirPattern::Variant(..) | HirPattern::Tuple(_) => {
                        return Ok(bits(TY_BOOL_ID, 0));
                    }
                    _ => {}
                }
            }
            if value.ty & NULLABLE_TYPE_BIT != 0
                && matches!(
                    frame.body.patterns().get(p),
                    Some(HirPattern::Literal(
                        Literal::Bool(_)
                            | Literal::Int(_)
                            | Literal::U64(_)
                            | Literal::Str(_)
                            | Literal::RawStr(_),
                        _
                    ))
                )
            {
                let present = Expr::new(
                    value.ty & !NULLABLE_TYPE_BIT,
                    E::Unary {
                        opcode: OP_UNWRAP_OPT,
                        mode: 0,
                        value: value.clone(),
                    },
                );
                let test = frame.child((p, Some(present))).await?;
                return Ok(branch(
                    Expr::new(
                        TY_BOOL_ID,
                        E::Unary {
                            opcode: OP_IS_NULL,
                            mode: 0,
                            value: value.clone(),
                        },
                    ),
                    bits(TY_BOOL_ID, 0),
                    test,
                ));
            }
            let b = frame.body;
            let rhs = match *b.patterns().get(p).ok_or(INVALID)? {
                HirPattern::Tuple(block) => {
                    let mut condition = bits(TY_BOOL_ID, 1);
                    let arity = frame
                        .image
                        .types
                        .get(value.ty)
                        .ok_or(INVALID)?
                        .members
                        .len();
                    for (idx, p) in sema::tuple_patterns(b, block, arity).ok_or(INVALID)? {
                        let ty = frame
                            .image
                            .types
                            .get(value.ty)
                            .and_then(|t| t.members.get(idx))
                            .ok_or(INVALID)?
                            .1;
                        let part = Expr::new(
                            ty,
                            E::Field {
                                receiver: value.clone(),
                                index: short(idx)?,
                                optional: false,
                            },
                        );
                        condition = branch(
                            condition,
                            frame.child((p, Some(part))).await?,
                            bits(TY_BOOL_ID, 0),
                        );
                    }
                    return Ok(condition);
                }
                HirPattern::Rest => return Ok(bits(TY_BOOL_ID, 1)),
                HirPattern::Alternative(block) => {
                    let outer = std::mem::take(&mut frame.locals);
                    let mut alternatives = crate::model::expr::PatternAlternatives::default();
                    for s in b.block(block).ok_or(INVALID)? {
                        let HirStmt::Pattern(case) = *s else {
                            return Err(INVALID);
                        };
                        let test = frame.child((case, subject.clone())).await?;
                        alternatives
                            .push(test, std::mem::take(&mut frame.locals))
                            .ok_or(INVALID)?;
                    }
                    frame.locals = outer;
                    return alternatives.finish(&mut frame.locals).ok_or(INVALID);
                }
                HirPattern::Bind(k) => {
                    let name = b.text(k).ok_or(INVALID)?;
                    if name != "_" {
                        frame.locals.insert(name.to_owned(), value.clone());
                    }
                    return Ok(bits(TY_BOOL_ID, 1));
                }
                HirPattern::Literal(Literal::Null, _) => {
                    return Ok(Expr::new(
                        TY_BOOL_ID,
                        E::Unary {
                            opcode: OP_IS_NULL,
                            mode: 0,
                            value: value.clone(),
                        },
                    ));
                }
                HirPattern::Literal(lit, negative) => constant(
                    sema::resolve::pattern_literal(b, lit, negative).ok_or(INVALID)?,
                    Some(value.ty),
                )?,
                HirPattern::Variant(e, args, _) => {
                    let name = sema::dot_member_name(b, e)
                        .map(str::to_owned)
                        .or_else(|| sema::body_path_string(b, e))
                        .ok_or(INVALID)?;
                    let name = name.rsplit("::").next().ok_or(INVALID)?;
                    let (mode, payload) =
                        frame.image.types.variant(value.ty, name).ok_or(INVALID)?;
                    let mut receiver = value.clone();
                    if value.ty & NULLABLE_TYPE_BIT != 0 {
                        receiver = Expr::new(
                            value.ty & !NULLABLE_TYPE_BIT,
                            E::Unary {
                                opcode: OP_UNWRAP_OPT,
                                mode: 0,
                                value: receiver,
                            },
                        );
                    }
                    let mut test = Expr::new(
                        TY_BOOL_ID,
                        E::Unary {
                            opcode: OP_IS_VARIANT,
                            mode,
                            value: receiver.clone(),
                        },
                    );
                    if let Some(ty) = payload {
                        let extracted = Expr::new(
                            ty,
                            E::VariantPayload {
                                value: receiver,
                                variant: mode,
                                index: 0,
                            },
                        );
                        for stmt in b.block(args).ok_or(INVALID)? {
                            let HirStmt::Pattern(arg) = *stmt else {
                                continue;
                            };
                            let (pattern, subject) = match *b.patterns().get(arg).ok_or(INVALID)? {
                                HirPattern::Rest => continue,
                                HirPattern::Named(k, p) => {
                                    let (index, ty) = frame
                                        .image
                                        .types
                                        .field(ty, b.text(k).ok_or(INVALID)?)
                                        .ok_or(INVALID)?;
                                    (
                                        p,
                                        Expr::new(
                                            ty,
                                            E::Field {
                                                receiver: extracted.clone(),
                                                index,
                                                optional: false,
                                            },
                                        ),
                                    )
                                }
                                _ => (arg, extracted.clone()),
                            };
                            test = branch(
                                test,
                                frame.child((pattern, Some(subject))).await?,
                                bits(TY_BOOL_ID, 0),
                            );
                        }
                    }
                    if value.ty & NULLABLE_TYPE_BIT != 0 {
                        test = branch(
                            Expr::new(
                                TY_BOOL_ID,
                                E::Unary {
                                    opcode: OP_IS_NULL,
                                    mode: 0,
                                    value: value.clone(),
                                },
                            ),
                            bits(TY_BOOL_ID, 0),
                            test,
                        );
                    }
                    return Ok(test);
                }
                _ => return Err(INVALID),
            };
            Ok(Expr::new(
                TY_BOOL_ID,
                E::Binary {
                    opcode: OP_EQ_NE_CMP,
                    mode: 0,
                    left: value.clone(),
                    right: rhs,
                },
            ))
        })
    }

    fn skin_operands(&self, origin: OwnerId, args: &[HirArg]) -> Result<Vec<SkinOperand>> {
        let (_, _, body) = self.resolver.universe.body(origin).ok_or(INVALID)?;
        let params = body.params().values();
        let bound = sema::arguments::BoundArguments::bind(self.body, args, body, params);
        if !bound.valid(params) {
            return Err(INVALID);
        }
        args.iter()
            .zip(bound.actual_to_formal)
            .map(|(&arg, formal)| {
                let index = formal.ok_or(INVALID)?;
                let key = match arg {
                    HirArg::Named(k, _) => self.body.text(k),
                    _ => None,
                };
                let e = sema::arguments::actual(arg).ok_or(INVALID)?;
                let t = params.get(index).and_then(|p| p.ty).ok_or(INVALID)?;
                let ty = self
                    .image
                    .annotations
                    .get(&(origin, t))
                    .copied()
                    .ok_or(INVALID)?;
                Ok((short(index)?, key.map(str::to_owned), e, ty))
            })
            .collect()
    }
    pub(super) fn skin_args(
        &mut self,
        origin: OwnerId,
        args: &[HirArg],
    ) -> Result<Vec<(u16, Option<String>, Expr)>> {
        let mut values = Vec::new();
        for (slot, key, e, ty) in self.skin_operands(origin, args)? {
            values.push((slot, key, self.expr(e, Some(ty))?));
        }
        values.sort_by_key(|v| v.0);
        Ok(values)
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn function(
        &mut self,
        origin: OwnerId,
        args: &[HirArg],
        want: Option<u16>,
    ) -> Result<Expr> {
        let (_, _, body) = self.resolver.universe.body(origin).ok_or(INVALID)?;
        let params = sema::resolve::extract_fn_params(body);
        let bound = sema::arguments::BoundArguments::bind(self.body, args, body, &params);
        if !bound.valid(&params) {
            return Err(INVALID);
        }
        let mut locals = BTreeMap::new();
        for (arg, formal) in args.iter().zip(bound.actual_to_formal) {
            let p = params.get(formal.ok_or(INVALID)?).ok_or(INVALID)?;
            let e = sema::arguments::actual(*arg).ok_or(INVALID)?;
            let hint = p.ty.and_then(|t| self.annotation_hint(origin, body, t));
            locals.insert(
                body.text(p.name).ok_or(INVALID)?.to_owned(),
                self.expr(e, hint).await?,
            );
        }
        let root = self.image.active_functions.is_empty();
        let key = (origin, want);
        if !root
            && let Some((arguments, result)) = self.image.function_results.get(&key)
            && arguments == &locals
        {
            return Ok(result.clone());
        }
        let arguments = (!root).then(|| locals.clone());
        if self.image.active_functions.len() >= 32 || !self.image.active_functions.insert(origin) {
            return Err(CAP);
        }
        let caller = self.enter_owner(origin, body);
        self.locals = locals;
        let value = async {
            for p in params {
                let n = body.text(p.name).ok_or(INVALID)?;
                if !self.locals.contains_key(n) {
                    let hint = p.ty.and_then(|t| self.annotation_hint(origin, body, t));
                    let value = self.expr(p.default.ok_or(INVALID)?, hint).await?;
                    self.locals.insert(n.to_owned(), value);
                }
            }
            let stmts = body.block(body.root().fields).ok_or(INVALID)?;
            let result = stmts
                .iter()
                .find_map(|s| {
                    if let HirStmt::Expr(e) = *s {
                        Some(e)
                    } else {
                        None
                    }
                })
                .ok_or(INVALID)?;
            let ty = stmts.iter().find_map(|s| {
                if let HirStmt::Type(t) = *s {
                    self.annotation_hint(origin, body, t)
                } else {
                    None
                }
            });
            self.expr(result, ty.or(want)).await
        }
        .await;
        self.resume_owner(caller);
        self.image.active_functions.remove(&origin);
        if root {
            self.image.function_results.clear();
        } else if let (Some(args), Ok(result)) = (arguments, &value) {
            self.image
                .function_results
                .insert(key, (args, result.clone()));
        }
        value
    }
}

impl Owner<'_, '_> {
    // Preserve each alternative in a nullable slot when skin argument layouts differ.
    pub(super) fn skin_choice(&mut self, id: ExprId) -> Result<Expr> {
        self.emit_expr(ExprRequest::Skin(id))
    }
}
impl EmitFrame<'_, '_, '_, '_> {
    async fn emit_skin(&mut self, id: ExprId) -> Result<Expr> {
        let b = self.body;
        let id = sema::unwrap_group(b, id);
        if let Some(HirExpr::List(args)) = b.exprs().get(id) {
            let mut values = Vec::new();
            for &arg in args.get(b.args()).ok_or(INVALID)? {
                let HirArg::Value(e) = arg else {
                    return Err(INVALID);
                };
                values.push(self.child(ExprRequest::Skin(e)).await?);
            }
            return self.pack_tuple(values);
        }
        let Some(&HirExpr::Ternary {
            cond,
            then_expr,
            else_expr,
        }) = b.exprs().get(id)
        else {
            return self.expr(id, None).await;
        };
        let test = self.expr(cond, Some(TY_BOOL_ID)).await?;
        let yes = self.child(ExprRequest::Skin(then_expr)).await?;
        let no = self.child(ExprRequest::Skin(else_expr)).await?;
        if yes.ty == TY_NULL_LITERAL
            || no.ty == TY_NULL_LITERAL
            || yes.ty & !NULLABLE_TYPE_BIT == no.ty & !NULLABLE_TYPE_BIT
        {
            return Ok(branch(test, yes, no));
        }
        let ty = self
            .image
            .types
            .tuple([yes.ty | NULLABLE_TYPE_BIT, no.ty | NULLABLE_TYPE_BIT])
            .map_err(|_| CAP)?;
        let pair = |a, b| {
            Expr::new(
                ty,
                E::Composite {
                    slots: vec![(0, a), (1, b)],
                },
            )
        };
        Ok(branch(
            test,
            pair(yes, bits(TY_NULL_LITERAL, 0)),
            pair(bits(TY_NULL_LITERAL, 0), no),
        ))
    }
}
impl Owner<'_, '_> {
    fn pack_tuple(&mut self, values: Vec<Expr>) -> Result<Expr> {
        let ty = self
            .image
            .types
            .tuple(values.iter().map(|v| {
                if v.ty == TY_NULL_LITERAL {
                    TY_U64_ID | NULLABLE_TYPE_BIT
                } else {
                    v.ty
                }
            }))
            .map_err(|_| CAP)?;
        let slots = values
            .into_iter()
            .enumerate()
            .map(|(idx, v)| Ok((short(idx)?, v)))
            .collect::<Result<Vec<_>>>()?;
        Ok(Expr::new(ty, E::Composite { slots }))
    }
}

impl EmitFrame<'_, '_, '_, '_> {
    async fn builtin(
        &mut self,
        name: &str,
        args: &[HirArg],
        want: Option<u16>,
    ) -> Result<Option<Expr>> {
        if let ("calc", [HirArg::Value(value)]) = (name, args) {
            return self.expr(*value, Some(TY_LENGTH_ID)).await.map(Some);
        }
        if name == "ratio_div" {
            let [
                HirArg::Value(num),
                HirArg::Value(den),
                HirArg::Value(fallback),
            ] = args
            else {
                return Err(INVALID);
            };
            let num = self.expr(*num, None).await?;
            let den = self.expr(*den, None).await?;
            let fallback = self.expr(*fallback, Some(TY_RATIO_ID)).await?;
            return Ok(Some(ratio_div(num, den, fallback)));
        }
        if name == "lookup" {
            let [HirArg::Value(table), HirArg::Value(key)] = args else {
                return Err(INVALID);
            };
            let table = self.expr(*table, None).await?;
            let nominal = self
                .image
                .types
                .get(table.ty)
                .filter(|n| n.kind == NominalTypeKind::KeyedTable)
                .ok_or(INVALID)?;
            let [(_, k), (_, v)] = nominal.members.as_slice() else {
                return Err(INVALID);
            };
            let ty = *v | NULLABLE_TYPE_BIT;
            let key = self.expr(*key, Some(*k)).await?;
            return Ok(Some(Expr::new(
                ty,
                E::Apply {
                    opcode: OP_KEYED_LOOKUP,
                    mode: 0,
                    args: vec![table, key],
                },
            )));
        }
        if matches!(name, "contains" | "find_key") {
            let (list, field, target) = match args {
                [HirArg::Value(list), HirArg::Value(target)] if name == "contains" => {
                    (*list, None, *target)
                }
                [
                    HirArg::Value(list),
                    HirArg::Value(field),
                    HirArg::Value(target),
                ] if name == "find_key" => (*list, Some(*field), *target),
                _ => return Err(INVALID),
            };
            let list_hint = if matches!(self.body.exprs().get(list),Some(HirExpr::List(slice)) if slice.is_empty())
            {
                let elem = if field.is_some() {
                    want.ok_or(INVALID)?
                } else {
                    self.expr(target, None).await?.ty
                };
                Some(self.image.types.list(elem).map_err(|_| CAP)?)
            } else {
                None
            };
            let list = self.expr(list, list_hint).await?;
            let element = self.image.types.list_elem(list.ty).ok_or(INVALID)?;
            let (ty, mode, key) = if let Some(field) = field {
                let (slot, t) = self
                    .image
                    .types
                    .field(
                        element,
                        sema::dot_member_name(self.body, field).ok_or(INVALID)?,
                    )
                    .ok_or(INVALID)?;
                (element | NULLABLE_TYPE_BIT, slot, t)
            } else {
                (TY_BOOL_ID, LOOKUP_CONTAINS, element)
            };
            let value = self.expr(target, Some(key)).await?;
            return Ok(Some(Expr::new(
                ty,
                E::Apply {
                    opcode: OP_BOUNDED_LOOKUP,
                    mode,
                    args: vec![list, value],
                },
            )));
        }
        if name == "is_provided"
            && let [HirArg::Value(e)] = args
        {
            let E::Load { a, .. } = self.expr(*e, None).await?.kind else {
                return Err(INVALID);
            };
            return Ok(Some(Expr::new(
                TY_BOOL_ID,
                E::Load {
                    opcode: OP_IS_PROVIDED,
                    a,
                    b: 0,
                },
            )));
        }
        if name == "has_slot" {
            let symbol = match args {
                [] => u32::MAX,
                [HirArg::Value(e)] => {
                    let inner = sema::unwrap_group(self.body, *e);
                    let Some(&HirExpr::Ident(sym)) = self.body.exprs().get(inner) else {
                        return Err(INVALID);
                    };
                    let slot_name = self.body.text(sym).ok_or(INVALID)?;
                    self.image.strings.id(slot_name)?
                }
                _ => return Err(INVALID),
            };
            return Ok(Some(Expr::new(
                TY_BOOL_ID,
                E::Load {
                    opcode: OP_HAS_SLOT,
                    a: symbol as u16,
                    b: (symbol >> 16) as u16,
                },
            )));
        }
        if name == "input_prompt"
            && let [HirArg::Value(action), rest @ ..] = args
        {
            let path = sema::body_path_string(self.body, *action).ok_or(INVALID)?;
            let sym = self
                .resolver
                .universe
                .resolve(self.origin.file, &path)
                .ok_or(INVALID)?;
            let (key, _) = self
                .image
                .actions
                .get(&(sym.owner, sym.bus_member.clone()))
                .ok_or(INVALID)?;
            let mut fields = vec![constant(V::String(key.clone()), None)?];
            if let [HirArg::Named(_, e) | HirArg::Value(e)] = rest {
                fields.push(constant(
                    V::String(sema::dot_member_name(self.body, *e).ok_or(INVALID)?.into()),
                    None,
                )?);
            }
            let request = self.pack_tuple(fields)?;
            return Ok(Some(Expr::new(
                TY_RICH_TEXT_ID,
                E::Apply {
                    opcode: OP_LOAD_I18N,
                    mode: u16::MAX,
                    args: vec![request],
                },
            )));
        }
        if name == "span" {
            return self.rich_span(args).await.map(Some);
        }
        if name == "rich"
            && let [HirArg::Value(e)] = args
            && let Some(HirExpr::List(args)) = self.body.exprs().get(*e)
        {
            let items = args.get(self.body.args()).ok_or(INVALID)?;
            let mut spans = Vec::with_capacity(items.len());
            for &arg in items {
                let HirArg::Value(e) = arg else {
                    return Err(INVALID);
                };
                spans.push(self.expr(e, None).await?);
            }
            return Ok(Some(Expr::new(
                TY_RICH_TEXT_ID,
                if spans.is_empty() {
                    E::Apply {
                        opcode: OP_BUILD_RICH_TEXT,
                        mode: 0,
                        args: vec![Expr::new(
                            self.image.types.list(TY_RICH_SPAN_ID).map_err(|_| CAP)?,
                            E::Composite { slots: Vec::new() },
                        )],
                    }
                } else {
                    E::Rich(spans)
                },
            )));
        }
        if name == "asset"
            && let [HirArg::Value(e)] = args
        {
            let ty = if self.style.cursor_context {
                TY_ASSET_CURSOR_ID
            } else {
                match super::resources::literal_asset_kind(self.body, *e) {
                    Some(1) => TY_ASSET_ICON_ID,
                    Some(3) => TY_ASSET_CUE_ID,
                    Some(4) => TY_ASSET_FONT_ID,
                    Some(5) => TY_ASSET_CURSOR_ID,
                    _ => TY_ASSET_IMAGE_ID,
                }
            };
            let asset_want = want.filter(|&w| {
                matches!(
                    w & !NULLABLE_TYPE_BIT,
                    TY_ASSET_ICON_ID
                        | TY_ASSET_IMAGE_ID
                        | TY_ASSET_CUE_ID
                        | TY_ASSET_FONT_ID
                        | TY_ASSET_CURSOR_ID
                )
            });
            return self
                .expr(*e, Some(asset_want.unwrap_or(ty)))
                .await
                .map(Some);
        }
        if name == "repeat"
            && let [HirArg::Value(count_e), HirArg::Value(track_e)] = args
            && let Some(mode) = match sema::dot_member_name(self.body, *count_e) {
                Some("auto_fill") => Some(dag::SIZE_AUTO_FILL),
                Some("auto_fit") => Some(dag::SIZE_AUTO_FIT),
                _ => None,
            }
        {
            let track = as_track_size(self.expr(*track_e, Some(TY_TRACK_SIZE_ID)).await?);
            return Ok(Some(Expr::new(
                TY_TRACK_SIZE_ID,
                E::Apply {
                    opcode: OP_CONSTRUCT_SIZE,
                    mode,
                    args: vec![track],
                },
            )));
        }
        if name == "key_chord_spoken" {
            let [
                HirArg::Value(hint),
                HirArg::Value(mac),
                HirArg::Value(locale),
                HirArg::Value(labels),
            ] = args
            else {
                return Err(INVALID);
            };
            let pair = self.image.types.tuple([TY_STRING_ID; 2]).map_err(|_| CAP)?;
            let list = self.image.types.list(pair).map_err(|_| CAP)?;
            let ty = self
                .image
                .types
                .tuple([TY_STRING_ID, list])
                .map_err(|_| CAP)?;
            let values = vec![
                self.expr(*hint, Some(TY_STRING_ID)).await?,
                self.expr(*mac, Some(TY_BOOL_ID)).await?,
                Expr::new(
                    ty,
                    E::Composite {
                        slots: vec![
                            (0, self.expr(*locale, Some(TY_STRING_ID)).await?),
                            (1, self.expr(*labels, Some(list)).await?),
                        ],
                    },
                ),
            ];
            return Ok(Some(Expr::new(
                TY_STRING_ID | NULLABLE_TYPE_BIT,
                E::Apply {
                    opcode: OP_KEY_CHORD,
                    mode: KEY_CHORD_CAPTION,
                    args: values,
                },
            )));
        }
        if let Some((mode, keys)) = match name {
            "linear_gradient" => Some((dag::GRADIENT_LINEAR, &["angle", "stops"][..])),
            "radial_gradient" => Some((dag::GRADIENT_RADIAL, &["stops", "center"][..])),
            "conic_gradient" => Some((dag::GRADIENT_CONIC, &["stops", "from", "center"][..])),
            _ => None,
        } {
            let mut fields = vec![None; keys.len()];
            for a in args {
                let (index, e) = match *a {
                    HirArg::Value(e)
                        if name == "conic_gradient"
                            && matches!(self.body.exprs().get(e), Some(HirExpr::Tuple(_))) =>
                    {
                        (Some(2), e)
                    }
                    HirArg::Value(e) => (fields.iter().position(Option::is_none), e),
                    HirArg::Named(k, e) => (
                        keys.iter().position(|&key| Some(key) == self.body.text(k)),
                        e,
                    ),
                    _ => return Err(INVALID),
                };
                *fields.get_mut(index.ok_or(INVALID)?).ok_or(INVALID)? = Some(e);
            }
            let mut values = Vec::new();
            for (key, e) in keys.iter().zip(fields) {
                let Some(e) = e else { continue };
                let ty = match *key {
                    "stops" => {
                        let stop = self
                            .image
                            .types
                            .tuple([TY_COLOR_ID, TY_RATIO_ID])
                            .map_err(|_| CAP)?;
                        self.image.types.list(stop).map_err(|_| CAP)?
                    }
                    "center" => self.image.types.tuple([TY_RATIO_ID; 2]).map_err(|_| CAP)?,
                    _ => TY_ANGLE_ID,
                };
                values.push(self.expr(e, Some(ty)).await?);
            }
            return Ok(Some(Expr::new(
                TY_GRADIENT_ID,
                E::Apply {
                    opcode: OP_BUILD_GRADIENT,
                    mode,
                    args: values,
                },
            )));
        }
        // Scalar unbounded clamp is exactly max(lo, value). Never encode a
        // policy sentinel as a length. Size clamps retain their axis policy.
        let (name, args) = match (name, args) {
            ("clamp", [prefix @ .., HirArg::Value(hi)])
                if prefix.len() == 2
                    && want != Some(TY_SIZE_SPEC_ID)
                    && sema::dot_member_name(self.body, sema::unwrap_group(self.body, *hi))
                        == Some("unbounded") =>
            {
                ("max", prefix)
            }
            _ => (name, args),
        };
        let size_clamp = sema::size_clamp(name, args)
            .filter(|_| name != "clamp" || want == Some(TY_SIZE_SPEC_ID));
        let name = if size_clamp.is_some() { "clamp" } else { name };
        let want = if size_clamp.is_some() {
            Some(TY_SIZE_SPEC_ID)
        } else {
            want
        };
        let (arity, opcode, mode) = match name {
            "key_chord_caption" => (2, OP_KEY_CHORD, KEY_CHORD_CAPTION),
            "key_chord_aria" => (2, OP_KEY_CHORD, KEY_CHORD_ARIA),
            "fr" if want == Some(TY_TRACK_SIZE_ID) => (1, OP_CONSTRUCT_SIZE, dag::SIZE_TRACK_FR),
            _ => match dag::builtin_apply_info(name) {
                Some(info) => info,
                None => return Ok(None),
            },
        };
        if size_clamp.is_none() && args.len() != arity {
            return Err(INVALID);
        }
        let mut values = Vec::with_capacity(arity);
        for idx in 0..arity {
            let e = if let Some(bounds) = size_clamp {
                let Some(e) = *bounds.get(idx).ok_or(INVALID)? else {
                    let tag = *[LEN_TAG_DP, 1, 8].get(idx).ok_or(INVALID)?;
                    values.push(bits(TY_SIZE_SPEC_ID, length_bits(tag, 0.)));
                    continue;
                };
                e
            } else if let HirArg::Value(e) = *args.get(idx).ok_or(INVALID)? {
                e
            } else {
                return Err(INVALID);
            };
            let hint = match name {
                "fit_content" => Some(TY_LENGTH_ID),
                "repeat" if idx == 0 => Some(TY_INT_ID),
                "minmax" | "repeat" | "auto_fill" | "auto_fit" => Some(TY_TRACK_SIZE_ID),
                "clamp" if want == Some(TY_SIZE_SPEC_ID) => match idx {
                    1 if self
                        .typed_body(self.origin)
                        .and_then(|body| {
                            body.operand_types
                                .get(sema::unwrap_group(self.body, e).index())
                        })
                        .copied()
                        .flatten()
                        == Some(sema::types::PrimitiveType::Size) =>
                    {
                        Some(TY_SIZE_SPEC_ID)
                    }
                    2 => Some(crate::model::types::nullable(TY_LENGTH_ID)),
                    _ => Some(TY_LENGTH_ID),
                },
                "min" | "max" | "clamp" if matches!(want, Some(TY_LENGTH_ID | TY_SIZE_SPEC_ID)) => {
                    Some(TY_LENGTH_ID)
                }
                "pct" | "ratio" | "fr" | "flex_fit" | "srgba" | "linear_rgba" => Some(TY_NUMBER_ID),
                "oklch" if idx < 2 => Some(TY_NUMBER_ID),
                "mix_color" | "with_alpha" => Some(if idx + 1 == arity {
                    TY_NUMBER_ID
                } else {
                    TY_COLOR_ID
                }),
                _ => None,
            };
            let mut value = self.expr(e, hint).await?;
            if hint == Some(TY_NUMBER_ID) && matches!(value.ty, TY_INT_ID | TY_RATIO_ID) {
                value = as_number(value);
            }
            if hint == Some(TY_TRACK_SIZE_ID) {
                value = as_track_size(value);
            }
            values.push(value);
        }
        let mut mode = mode;
        let mut opcode = opcode;
        if name == "clamp"
            && let [_, preferred, upper] = values.as_mut_slice()
        {
            if upper.ty == TY_NULL_LITERAL {
                if want == Some(TY_SIZE_SPEC_ID) {
                    *upper = bits(TY_SIZE_SPEC_ID, length_bits(8, 0.));
                } else {
                    values.pop();
                    opcode = OP_PURE_ARITH;
                    mode = dag::ARITH_MAX;
                }
            } else if upper.ty == crate::model::types::nullable(TY_LENGTH_ID) {
                // clamp(lo, v, none) = clamp(lo, v, v) = max(lo, v).
                let bound = upper.clone();
                *upper = if want == Some(TY_SIZE_SPEC_ID) {
                    let absent = Expr::new(
                        TY_BOOL_ID,
                        E::Unary {
                            opcode: OP_IS_NULL,
                            mode: 0,
                            value: bound.clone(),
                        },
                    );
                    let length = Expr::new(
                        TY_LENGTH_ID,
                        E::Unary {
                            opcode: OP_UNWRAP_OPT,
                            mode: 0,
                            value: bound,
                        },
                    );
                    branch(
                        absent,
                        bits(TY_SIZE_SPEC_ID, length_bits(8, 0.)),
                        as_size(length),
                    )
                } else {
                    Expr::new(
                        TY_LENGTH_ID,
                        E::Coalesce {
                            left: bound,
                            right: preferred.clone(),
                        },
                    )
                };
            }
        }
        let first = values.first().ok_or(INVALID)?.ty;
        let ty = match name {
            "clamp"
                if want == Some(TY_SIZE_SPEC_ID)
                    || values.iter().any(|v| v.ty == TY_SIZE_SPEC_ID) =>
            {
                opcode = OP_CONSTRUCT_SIZE;
                values = values.into_iter().map(as_size).collect();
                TY_SIZE_SPEC_ID
            }
            "key_chord_caption" | "key_chord_aria" => TY_STRING_ID | NULLABLE_TYPE_BIT,
            "fit_content" | "minmax" | "repeat" | "auto_fill" | "auto_fit" => TY_TRACK_SIZE_ID,
            "len" => TY_INT_ID,
            "pct" => TY_LENGTH_ID,
            "ratio" => TY_RATIO_ID,
            "fr" if want == Some(TY_TRACK_SIZE_ID) => TY_TRACK_SIZE_ID,
            "fr" | "flex_fit" => TY_SIZE_SPEC_ID,
            "srgba" | "linear_rgba" | "oklch" | "with_alpha" | "mix_color" => TY_COLOR_ID,
            "inverse_lerp" => TY_NUMBER_ID,
            _ if let Some(math) = fret_loader::MathIntrinsic::by_name(name) => {
                math.signature().return_type()
            }
            "lerp" => interpolation_type(first),
            "remap" => {
                let out_ty = values.get(3).ok_or(INVALID)?.ty;
                interpolation_type(out_ty)
            }
            "ceil" | "floor" | "round" if first != TY_INT_ID => TY_NUMBER_ID,
            _ if values.iter().any(|e| e.ty == TY_NUMBER_ID) => TY_NUMBER_ID,
            _ => first,
        };
        match mode {
            dag::COLOR_LINEAR_RGBA | dag::COLOR_SRGBA if opcode == OP_PURE_COLOR_OP => {
                let alpha = values.pop().ok_or(INVALID)?;
                let rgb = self.pack_tuple(values)?;
                values = vec![rgb, alpha];
            }
            dag::ARITH_LERP | dag::ARITH_INVERSE_LERP if opcode == OP_PURE_ARITH => {
                let sample = values.pop().ok_or(INVALID)?;
                let range = self.pack_tuple(values)?;
                values = vec![range, sample];
            }
            dag::ARITH_REMAP if opcode == OP_PURE_ARITH => {
                let packed = self.pack_tuple(values)?;
                values = vec![packed];
            }
            _ => {}
        }
        Ok(Some(
            self.image.builtin_folds.apply(ty, opcode, mode, values),
        ))
    }

    async fn rich_span(&mut self, args: &[HirArg]) -> Result<Expr> {
        use fret_loader::schema::rich_span_fields::STYLE_KEYS;
        let mut text = None;
        let mut fields = BTreeMap::new();
        for &arg in args {
            match arg {
                HirArg::Value(e) => text = Some(self.expr(e, None).await?),
                HirArg::Named(k, e) => {
                    let name = self.body.text(k).ok_or(INVALID)?;
                    if name == "text" {
                        text = Some(self.expr(e, None).await?);
                    } else {
                        fields.insert(name, e);
                    }
                }
                _ => return Err(INVALID),
            }
        }
        let text = text.ok_or(INVALID)?;
        let mut types = Vec::new();
        let mut slots = Vec::new();
        for (idx, &name) in STYLE_KEYS.iter().enumerate() {
            // Span fields use the same scalar encoding as node overrides.
            // Presence is tracked separately for each slot of the style tuple.
            let ty = property_type(name).ok_or(INVALID)? & !NULLABLE_TYPE_BIT;
            types.push(ty | NULLABLE_TYPE_BIT);
            let v = if let Some(e) = fields.remove(name) {
                self.expr(e, Some(ty)).await?
            } else {
                bits(TY_NULL_LITERAL, 0)
            };
            slots.push((short(idx)?, v));
        }
        let style = Expr::new(
            self.image.types.tuple(types).map_err(|_| CAP)?,
            E::Composite { slots },
        );
        Ok(Expr::new(
            TY_RICH_SPAN_ID,
            E::Apply {
                opcode: OP_RICH_SPAN,
                mode: 0,
                args: vec![text, style],
            },
        ))
    }
    async fn emit_material(&mut self, id: ExprId) -> Result<Expr> {
        let b = self.body;
        let Some(HirExpr::Record(args)) = b.exprs().get(sema::unwrap_group(b, id)) else {
            return self.expr(id, None).await;
        };
        self.inline_record(args.get(b.args()).ok_or(INVALID)?, true)
            .await
    }
}

type SkinOperand = (u16, Option<String>, ExprId, u16);

#[test]
fn constant_ratio_div_has_one_dag_node_and_preserves_signed_zero() {
    for (num, den, expected) in [
        (i64::MIN, i64::MIN, 1f64),
        (i64::MAX, 1, 1.),
        (0, -4, -0.),
        (1, 0, 0.5),
        (1, 4, 0.25),
    ] {
        let expr = ratio_div(
            bits(TY_INT_ID, num as u64),
            bits(TY_INT_ID, den as u64),
            bits(TY_RATIO_ID, 0.5f64.to_bits()),
        );
        assert_eq!(expr.preorder().count(), 1);
        assert!(
            matches!(expr.kind,E::Constant(Constant::Bits(value)) if value==expected.to_bits())
        );
    }
}
