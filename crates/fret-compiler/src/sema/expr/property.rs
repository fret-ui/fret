//! Property type hints and conversions from wire types.

use super::*;

impl<'a> ExprChecker<'a> {
    pub(super) fn check_property(&mut self, prop: &str, id: ExprId, env: &LocalEnv) -> TypeId {
        let prev_cursor = self.cursor_context;
        self.cursor_context = prop == "cursor";
        let hint = self.property_hint(prop);
        let result = if let Some(expected) = self.assigned_property_type(hint) {
            self.check_expr_assigned(id, env, expected)
        } else {
            self.check_expr(id, env, hint)
        };
        self.cursor_context = prev_cursor;
        result
    }

    pub(super) fn assigned_property_type(&self, hint: Option<TypeId>) -> Option<TypeId> {
        hint.filter(|&id| {
            matches!(
                self.resolver.types.as_primitive(id),
                Some(PrimitiveType::NonPercentLength | PrimitiveType::AssetIcon)
            )
        })
    }

    pub(super) fn property_hint(&mut self, prop: &str) -> Option<TypeId> {
        if prop == "cursor" {
            Some(self.prim(PrimitiveType::U64))
        } else if prop == "line_height" {
            Some(self.prim(PrimitiveType::LineHeight))
        } else if matches!(prop, "radial_fill" | "visible_ratio") {
            Some(self.prim(PrimitiveType::Ratio))
        } else {
            self.resolver.types.property_hint(prop)
        }
    }
}

impl TypeArena {
    pub(in crate::sema) fn type_from_abi_id(&mut self, abi: u16) -> TypeId {
        use fret_loader::*;
        let is_opt = abi & NULLABLE_TYPE_BIT != 0;
        let base = abi & !NULLABLE_TYPE_BIT;
        let prim = match base {
            TY_ASSET_CUE_ID => PrimitiveType::AssetCue,
            TY_ASSET_FONT_ID => PrimitiveType::AssetFont,
            TY_ASSET_CURSOR_ID => PrimitiveType::AssetCursor,
            TY_ASSET_IMAGE_ID => PrimitiveType::AssetImage,
            TY_ASSET_ICON_ID => PrimitiveType::AssetIcon,
            TY_BOOL_ID => PrimitiveType::Bool,
            TY_INT_ID => PrimitiveType::Int,
            TY_U64_ID => PrimitiveType::U64,
            TY_NUMBER_ID => PrimitiveType::Number,
            TY_RATIO_ID => PrimitiveType::Ratio,
            TY_RATIO_SCALE_ID => PrimitiveType::RatioScale,
            TY_LINE_HEIGHT_ID => PrimitiveType::LineHeight,
            TY_LENGTH_ID => PrimitiveType::Length,
            TY_ANGLE_ID => PrimitiveType::Angle,
            TY_DURATION_ID => PrimitiveType::Duration,
            TY_COLOR_ID => PrimitiveType::Color,
            TY_GRADIENT_ID => PrimitiveType::Gradient,
            TY_STRING_ID => PrimitiveType::String,
            TY_RICH_SPAN_ID => PrimitiveType::RichSpan,
            TY_RICH_TEXT_ID => PrimitiveType::RichText,
            TY_SIZE_SPEC_ID => PrimitiveType::Size,
            TY_TRACK_SIZE_ID => PrimitiveType::TrackSize,
            _ => return self.unknown(),
        };
        let ty = self.primitive(prim);
        if is_opt { self.option(ty) } else { ty }
    }

    pub(super) fn property_hint(&mut self, prop: &str) -> Option<TypeId> {
        use fret_loader::schema::{BuiltinProp, PropertyDomain};
        let domain = BuiltinProp::from_name(prop).map(BuiltinProp::domain);
        if domain == Some(PropertyDomain::Tracks) || prop == "columns" {
            let track = self.primitive(PrimitiveType::TrackSize);
            return Some(self.list(track));
        }
        if domain == Some(PropertyDomain::Shadows) {
            let fields = BuiltinProp::BoxShadow
                .record_fields()?
                .iter()
                .map(|&(name, abi)| (name.to_owned(), self.type_from_abi_id(abi)))
                .collect();
            let shadow = self.record(fields);
            return Some(self.list(shadow));
        }
        let prim = match domain {
            Some(PropertyDomain::Opacity) => PrimitiveType::Ratio,
            Some(PropertyDomain::NonPercentLength) => PrimitiveType::NonPercentLength,
            Some(PropertyDomain::Paint) => PrimitiveType::Color,
            Some(PropertyDomain::UpperBound) => PrimitiveType::UpperBound,
            Some(PropertyDomain::Toggle) => PrimitiveType::Bool,
            _ if prop == "bg_gradient" => {
                return Some(self.type_from_abi_id(
                    fret_loader::TY_GRADIENT_ID | fret_loader::NULLABLE_TYPE_BIT,
                ));
            }
            _ => {
                return crate::model::expr::property_type(prop).map(|id| self.type_from_abi_id(id));
            }
        };
        Some(self.primitive(prim))
    }
}
