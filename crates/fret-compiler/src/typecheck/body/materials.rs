use super::*;
use crate::{MaterialShaderParam, MaterialShaderParamType, MaterialShaderRef, MaterialShaderSite};

impl Checker<'_> {
    pub(super) fn material_names(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        value: &Expr,
    ) -> Option<BTreeSet<String>> {
        let names = self
            .static_values()
            .origins(value)
            .map(|origin| {
                expr::text(origin?)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            })
            .collect::<Option<BTreeSet<_>>>()
            .filter(|names| !names.is_empty());
        if names.is_none() {
            self.error(
                site,
                node,
                "E205",
                "@material requires statically resolvable, nonempty shader names",
            );
        }
        names
    }

    pub(super) fn record_material_shaders(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        names: BTreeSet<String>,
        params: Option<Ty>,
    ) {
        let (layout, fields) = if let Some(ty) = params {
            if self.checked.types.has_schema_parameter(ty) {
                return;
            }
            let Some(record) = self.checked.types.get(ty).filter(|record| {
                !optional(ty) && record.kind == NominalTypeKind::Struct && !record.adapter
            }) else {
                self.error(
                    site,
                    node,
                    "E205",
                    "material params must be a non-null record",
                );
                return;
            };
            let Some(byte_size) = wire_layout(&self.checked.types, ty, 0)
                .and_then(|(size, _)| size.checked_next_multiple_of(16))
                .filter(|&size| size <= MAX_MATERIAL_PARAM_BYTES)
            else {
                self.error(site, node, "E613", "material reflection exceeds 64 bytes");
                return;
            };
            let mut fields = record
                .members
                .iter()
                .map(|(name, field_ty)| MaterialShaderParam {
                    name: name.clone(),
                    ty: parameter_type(&self.checked.types, *field_ty),
                    wire_type: self.checked.types.wire_type_label(*field_ty),
                    nullable: optional(*field_ty),
                    has_default: self
                        .struct_field(ty, name)
                        .is_some_and(|(_, field)| field.default_value().is_some()),
                })
                .collect::<Vec<_>>();
            fields.sort_unstable_by(|left, right| left.name.cmp(&right.name));
            (
                MaterialParamLayout {
                    material_name_hash: 0,
                    param_schema_hash: self.checked.types.abi_hash(ty),
                    byte_size,
                    flags: 0,
                },
                fields,
            )
        } else {
            (
                MaterialParamLayout {
                    material_name_hash: 0,
                    param_schema_hash: 0,
                    byte_size: 0,
                    flags: 0,
                },
                Vec::new(),
            )
        };
        let origin = MaterialShaderSite {
            path: self.path(site.module).to_owned(),
            span: (node.range().start, node.range().end),
        };
        for name in names {
            if let Some(previous) = self.checked.material_shaders.get_mut(&name) {
                if self.checked.bus.materials.get(&name) == Some(&layout)
                    && previous.params == fields
                {
                    previous.sites.insert(origin.clone());
                } else {
                    self.material_conflicts.push(CompilerDiagnostic::error(
                        "E205",
                        origin.path.clone(),
                        Some(origin.span),
                        format!("material `{name}` uses incompatible parameter signatures"),
                    ));
                }
            } else {
                self.checked.bus.materials.insert(name.clone(), layout);
                self.checked.material_shaders.insert(
                    name.clone(),
                    MaterialShaderRef {
                        name,
                        param_schema_hash: layout.param_schema_hash,
                        byte_size: layout.byte_size,
                        params: fields.clone(),
                        sites: BTreeSet::from([origin.clone()]),
                    },
                );
            }
        }
    }

    pub(super) fn mod_material_params(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        value: Expr,
    ) -> Option<Expr> {
        let Some(record) = self.checked.types.get(value.ty).filter(|record| {
            !optional(value.ty) && record.kind == NominalTypeKind::Struct && !record.adapter
        }) else {
            return Some(value);
        };
        if record.members.is_sorted_by(|left, right| left.0 < right.0) {
            return Some(value);
        }
        let mut fields: Vec<_> = record.members.iter().cloned().enumerate().collect();
        fields.sort_unstable_by(|(_, left), (_, right)| left.0.cmp(&right.0));
        // Mod images have no reflected field names. Only the material binding
        // uses the lexical order of the host grant. Other uses keep the nominal ABI.
        let result = self.checked.types.anonymous(
            NominalTypeKind::Struct,
            fields.iter().map(|(_, field)| field.clone()).collect(),
        );
        let ty = self.type_result(result, site, node)?;
        let values = fields.into_iter().map(|(index, (_, ty))| {
            let index = index as u16;
            if let ExprKind::Composite { slots } = &value.kind
                && let Some((_, field)) = slots.iter().find(|(slot, _)| *slot == index)
            {
                return field.clone();
            }
            Expr {
                ty,
                kind: ExprKind::Field {
                    receiver: Box::new(value.clone()),
                    index,
                    optional: false,
                },
            }
        });
        self.slotted(site, node, ty, values.collect())
    }
}

fn parameter_type(types: &Types, ty: Ty) -> MaterialShaderParamType {
    use MaterialShaderParamType::*;
    let ty = base(ty);
    match ty {
        TY_BOOL_ID => Bool,
        TY_INT_ID => Int,
        TY_U64_ID => U64,
        TY_NUMBER_ID => Number,
        TY_RATIO_ID => Ratio,
        TY_RATIO_SCALE_ID => RatioScale,
        TY_LENGTH_ID => Length,
        TY_ANGLE_ID => Angle,
        TY_DURATION_ID => Duration,
        TY_COLOR_ID => Color,
        TY_ASSET_IMAGE_ID => Image,
        _ => match types
            .get(ty)
            .filter(|shape| {
                matches!(shape.kind, NominalTypeKind::Tuple | NominalTypeKind::Struct)
                    && shape
                        .members
                        .iter()
                        .all(|(_, lane)| matches!(*lane, TY_NUMBER_ID | TY_INT_ID | TY_RATIO_ID))
            })
            .map(|shape| shape.members.len())
        {
            Some(2) => Vec2,
            Some(3) => Vec3,
            Some(4) => Vec4,
            _ => Other(types.type_label(ty)),
        },
    }
}
