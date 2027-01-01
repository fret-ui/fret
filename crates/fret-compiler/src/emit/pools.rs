//! Value pools used by the compiler's ABI v1 ROM sections.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::{
    dag::{self, Expr, ExprKind as E},
    *,
};
use crate::{
    blake3_64,
    model::{
        expr::{LENGTH_PERCENT, length_parts, scalar},
        resources::{Asset, Resources},
        tokens::TEXT_STYLE_TAG,
        types::Types,
    },
};

/// Local offline reference for the original ROM binding. The DAG id still
/// identifies the binding and its type even when ROM can use a static value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PoolReference {
    SizingClamp(u32),
    Calc(u32),
    /// The complete `InkSlotId`, including the token or static gradient tag.
    Ink(u32),
}

type CalcTerms = BTreeMap<u32, u32>;

/// Slot starts indexed by their actual encoded addresses. Mod schema 2 is the
/// imported-slot namespace. A TextStyle's other three lanes are payload words.
#[derive(Debug, Default)]
struct LocalTokens(BTreeMap<(u8, u16), (u16, u8)>);

impl LocalTokens {
    fn address(&self, schema: u16, slot: u16, ty: u16) -> Result<(u8, u16, u8), LoadError> {
        let schema = u8::try_from(schema).map_err(|_| LoadError::TokenAbiMismatch)?;
        let &(actual, tag) = self
            .0
            .get(&(schema, slot))
            .ok_or(LoadError::TokenAbiMismatch)?;
        if actual != ty {
            return Err(LoadError::TokenAbiMismatch);
        }
        Ok((schema, slot, tag))
    }

    fn color(&self, schema: u8, slot: u16) -> Option<(u8, u16)> {
        (self.0.get(&(schema, slot)) == Some(&(TY_COLOR_ID, 0))).then_some((schema, slot))
    }
}

struct BindingContext<'a> {
    tokens: &'a LocalTokens,
    role: BundleRole,
    profile: &'a MountProfile,
}

enum StaticInk {
    Rgba([u32; 4]),
    Token(InkSlotId),
}

impl StaticInk {
    fn from_expr(expr: &Expr, tokens: &LocalTokens) -> Result<Option<Self>, LoadError> {
        match &expr.kind {
            E::Constant(Constant::Color(bits)) => Ok(Some(Self::Rgba(*bits))),
            E::Load {
                opcode: OP_LOAD_TOKEN,
                a,
                b,
            } if expr.ty == TY_COLOR_ID && *a >= 2 => {
                let (schema, slot, tag) = tokens.address(*a, *b, expr.ty)?;
                if tag != 0 {
                    return Err(LoadError::TokenAbiMismatch);
                }
                Ok(Some(Self::Token(InkSlotId::from_token(schema, slot))))
            }
            _ => Ok(None),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Pools {
    inks: Vec<[u32; 4]>,
    ink_ids: BTreeMap<[u32; 4], u32>,
    gradients: InternPool<[u8; GRADIENT_TEMPLATE_LEN]>,
    images: InternPool<[u8; BG_IMAGE_TEMPLATE_LEN]>,
    clamps: InternPool<[u64; 3]>,
    calcs: InternPool<CalcTerms>,
}

/// Encoded static bindings and token addresses for the current bundle.
#[derive(Default)]
pub(crate) struct StaticPools {
    pub(crate) pools: Pools,
    tokens: LocalTokens,
}
impl StaticPools {
    pub(crate) fn token(
        &mut self,
        schema: u16,
        slot: u16,
        ty: u16,
        tag: u8,
    ) -> Result<(), LoadError> {
        self.tokens
            .0
            .insert((schema.try_into().map_err(|_| INVALID)?, slot), (ty, tag));
        Ok(())
    }
    pub(crate) fn binding(
        &mut self,
        expr: &Expr,
        role: BundleRole,
        profile: &MountProfile,
    ) -> Result<(u8, u32), LoadError> {
        let context = BindingContext {
            role,
            profile,
            tokens: &self.tokens,
        };
        let reference = self.pools.static_binding(expr, &context);
        let Some(reference) = reference? else {
            return Ok((0, 0));
        };
        Ok(match reference {
            PoolReference::SizingClamp(id) => (1, id),
            PoolReference::Calc(id) => (2, id),
            PoolReference::Ink(id) => (3, id),
        })
    }

    pub(crate) fn bg_image(
        &mut self,
        expr: &Expr,
        types: &Types,
        assets: &[Asset],
        role: BundleRole,
        profile: &MountProfile,
    ) -> Result<(u8, u32), LoadError> {
        let context = BindingContext {
            role,
            profile,
            tokens: &self.tokens,
        };
        let id = self.pools.image(expr, types, assets, &context);
        let Some(id) = id? else {
            return Ok((0, 0));
        };
        Ok((4, id))
    }

    pub(crate) fn metric_length(
        &mut self,
        expr: &Expr,
        role: BundleRole,
    ) -> Result<Option<(u8, u32)>, LoadError> {
        self.pools.metric_length(expr, role)
    }

    pub(crate) fn calcs_len(&self) -> usize {
        self.pools.calcs.values.len()
    }

    pub(crate) fn truncate_calcs(&mut self, len: usize) {
        self.pools.calcs.truncate(len);
    }

    pub(crate) fn calc_flags(&self, id: u32) -> Option<(bool, bool)> {
        self.pools.calcs.values.get(id as usize).map(calc_flags)
    }

    pub(crate) fn text_style_token(
        &self,
        schema: u16,
        slot: u16,
        ty: u16,
    ) -> Result<Option<u32>, LoadError> {
        let (schema, slot, tag) = self.tokens.address(schema, slot, ty)?;
        Ok((tag == TEXT_STYLE_TAG).then_some(token_word(schema, slot)))
    }

    pub(crate) fn accepts_metric_token(
        &self,
        types: &Types,
        field: Metric,
        schema: u16,
        slot: u16,
        ty: u16,
    ) -> Result<Option<u32>, LoadError> {
        let (schema, slot, tag) = self.tokens.address(schema, slot, ty)?;
        Ok(field
            .accepts_token_types(types, ty, tag)
            .then_some(token_word(schema, slot)))
    }

    pub(crate) fn clear_tokens(&mut self) {
        self.tokens.0.clear();
    }
}
impl Pools {
    fn ink(
        &mut self,
        ink: StaticInk,
        context: &BindingContext<'_>,
    ) -> Result<InkSlotId, LoadError> {
        let bits = match ink {
            StaticInk::Rgba(bits) => bits,
            StaticInk::Token(token) => return Ok(token),
        };
        verify_static_rgba_slot(
            bits.map(f32::from_bits),
            context.role,
            context.profile.allow_mod_hdr_headroom,
        )?;
        let id = if let Some(&id) = self.ink_ids.get(&bits) {
            id
        } else {
            let id = count(self.inks.len())?;
            if id >= 1 << 30 {
                return Err(CAPACITY);
            }
            self.inks.push(bits);
            self.ink_ids.insert(bits, id);
            id
        };
        Ok(InkSlotId::from_static_rgba(id))
    }

    fn static_binding(
        &mut self,
        expr: &Expr,
        context: &BindingContext<'_>,
    ) -> Result<Option<PoolReference>, LoadError> {
        if let Some(ink) = StaticInk::from_expr(expr, context.tokens)? {
            return Ok(Some(PoolReference::Ink(self.ink(ink, context)?.0)));
        }
        if let E::Apply {
            opcode: OP_BUILD_GRADIENT,
            mode,
            args,
        } = &expr.kind
        {
            let index = self.gradient(*mode, args, context)?;
            return Ok(index.map(|id| PoolReference::Ink(InkSlotId::from_gradient(id, false).0)));
        }
        if let Some(args) = expr.size_clamp() {
            return self
                .clamp(args, context)
                .map(|id| id.map(PoolReference::SizingClamp));
        }
        let length = size_length(expr);
        if matches!(
            length.kind,
            E::Binary {
                opcode: OP_PURE_ARITH,
                ..
            }
        ) && let Some(terms) = calc_terms(length)
        {
            return Ok(Some(PoolReference::Calc(self.calc(terms, context.role)?)));
        }
        Ok(None)
    }

    fn gradient(
        &mut self,
        mode: u16,
        args: &[Expr],
        context: &BindingContext<'_>,
    ) -> Result<Option<u32>, LoadError> {
        let (stops, angle, center) = match (mode, args) {
            (dag::GRADIENT_LINEAR, [angle, stops]) => (stops, Some(angle), None),
            (dag::GRADIENT_RADIAL | dag::GRADIENT_CONIC, [stops]) => (stops, None, None),
            (dag::GRADIENT_RADIAL, [stops, center]) => (stops, None, Some(center)),
            (dag::GRADIENT_CONIC, [stops, angle]) => (stops, Some(angle), None),
            (dag::GRADIENT_CONIC, [stops, angle, center]) => (stops, Some(angle), Some(center)),
            _ => return Ok(None),
        };
        let E::Composite { slots } = &stops.kind else {
            return Ok(None);
        };
        if !(2..=8).contains(&slots.len()) {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        let angle = if let Some(angle) = angle {
            let Some(bits) = scalar(angle) else {
                return Ok(None);
            };
            f64::from_bits(bits) as f32
        } else {
            0.0
        };
        let center = if let Some(center) = center {
            let E::Composite { slots } = &center.kind else {
                return Ok(None);
            };
            let [(_, x), (_, y)] = slots.as_slice() else {
                return Ok(None);
            };
            let (Some(x), Some(y)) = (scalar(x), scalar(y)) else {
                return Ok(None);
            };
            [f64::from_bits(x) as f32, f64::from_bits(y) as f32]
        } else {
            [0.5, 0.5]
        };
        let mut stops = Vec::with_capacity(slots.len());
        for (_, stop) in slots {
            let E::Composite { slots } = &stop.kind else {
                return Ok(None);
            };
            let [(_, color), (_, ratio)] = slots.as_slice() else {
                return Ok(None);
            };
            let (Some(color), Some(ratio)) =
                (StaticInk::from_expr(color, context.tokens)?, scalar(ratio))
            else {
                return Ok(None);
            };
            stops.push((color, f64::from_bits(ratio) as f32));
        }
        let mut inks = [0u32; 8];
        let mut positions = [0f32; 8];
        for ((ink, position), (color, ratio)) in inks.iter_mut().zip(&mut positions).zip(stops) {
            *ink = self.ink(color, context)?.0;
            *position = ratio;
        }
        let mut bytes = Vec::with_capacity(GRADIENT_TEMPLATE_LEN);
        bytes.extend_from_slice(&[
            u8::try_from(mode).map_err(|_| INVALID)?,
            u8::try_from(slots.len()).map_err(|_| INVALID)?,
            0,
            0,
        ]);
        for value in [angle].into_iter().chain(center) {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for ink in inks {
            bytes.extend_from_slice(&ink.to_le_bytes());
        }
        for position in positions {
            bytes.extend_from_slice(&position.to_le_bytes());
        }
        let bytes: [u8; GRADIENT_TEMPLATE_LEN] = bytes.try_into().map_err(|_| INVALID)?;
        GradientTemplateDesc::decode_verify_and_relocate(
            &bytes,
            count(self.inks.len())?,
            &PoolRelocationBase::default(),
            |schema, slot| context.tokens.color(schema, slot),
        )?;
        Ok(Some(intern(&mut self.gradients, bytes, (1 << 29) - 1)?))
    }

    fn image(
        &mut self,
        expr: &Expr,
        types: &Types,
        assets: &[Asset],
        context: &BindingContext<'_>,
    ) -> Result<Option<u32>, LoadError> {
        let field = |name| {
            record_field_types(types, expr, name).filter(|value| value.ty != TY_NULL_LITERAL)
        };
        let Some(src) = field("src")
            .filter(|v| v.ty == TY_ASSET_IMAGE_ID)
            .and_then(scalar)
        else {
            return Ok(None);
        };
        let asset_id = u32::try_from(src).map_err(|_| INVALID)?;
        if !assets
            .get(usize::try_from(asset_id).map_err(|_| INVALID)?)
            .is_some_and(|asset| asset.kind == 2)
        {
            return Err(INVALID);
        }
        let option = |key, names: &[&str]| -> Option<u8> {
            let Some(value) = field(key) else {
                return Some(0);
            };
            variant_index_types(value, names, types)
        };
        let (Some(fit), Some(repeat), Some(sampling)) = (
            option("fit", &["fill", "contain", "cover", "scale_down"]),
            option("repeat", &["none", "x", "y", "both"]),
            option("sampling", &["linear", "nearest"]),
        ) else {
            return Ok(None);
        };
        let slices = if let Some(slice) = field("slice") {
            let Some(slices) = nine_slice_types(types, slice)? else {
                return Ok(None);
            };
            slices
        } else {
            [0.0; 4]
        };
        let tint = if let Some(tint) = field("tint") {
            let Some(ink) = StaticInk::from_expr(tint, context.tokens)? else {
                return Ok(None);
            };
            ink
        } else {
            StaticInk::Rgba([1f32.to_bits(); 4])
        };
        let tint = self.ink(tint, context)?;
        let mut bytes = Vec::with_capacity(BG_IMAGE_TEMPLATE_LEN);
        bytes.extend_from_slice(&asset_id.to_le_bytes());
        bytes.extend_from_slice(&tint.0.to_le_bytes());
        bytes.extend_from_slice(&[fit, repeat, sampling, 0]);
        bytes.extend_from_slice(&[0; 4]);
        for slice in slices {
            bytes.extend_from_slice(&slice.to_le_bytes());
        }
        let bytes: [u8; BG_IMAGE_TEMPLATE_LEN] = bytes.try_into().map_err(|_| INVALID)?;
        BgImageTemplateDesc::decode_verify_and_relocate(
            &bytes,
            count(assets.len())?,
            count(self.inks.len())?,
            &PoolRelocationBase::default(),
            |schema, slot| context.tokens.color(schema, slot),
        )?;
        Ok(Some(intern(&mut self.images, bytes, u32::MAX)?))
    }

    fn clamp(
        &mut self,
        args: &[Expr; 3],
        context: &BindingContext<'_>,
    ) -> Result<Option<u32>, LoadError> {
        let [min, preferred, max] = args;
        let (Some(min), Some(preferred), Some(max)) = (
            clamp_operand(min, context.tokens)?,
            clamp_operand(preferred, context.tokens)?,
            clamp_operand(max, context.tokens)?,
        ) else {
            return Ok(None);
        };
        let mut record = [0u64; 3];
        for (slot, operand) in record.iter_mut().zip([min, preferred, max]) {
            *slot = match operand {
                ClampOperand::Raw(raw) => raw,
                ClampOperand::Calc(terms) => {
                    length_word(LEN_TAG_STATIC_CALC, self.calc(terms, context.role)?)
                }
            };
        }
        Ok(Some(intern(
            &mut self.clamps,
            record,
            CALC_POOL_INDEX_MASK,
        )?))
    }

    fn calc(&mut self, terms: CalcTerms, role: BundleRole) -> Result<u32, LoadError> {
        if role == BundleRole::Mod && calc_flags(&terms).1 {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        intern(&mut self.calcs, terms, CALC_POOL_INDEX_MASK)
    }

    pub(crate) fn finish(self) -> Result<Vec<Section>, LoadError> {
        let mut sizing = Vec::new();
        sizing.extend_from_slice(&count(self.clamps.values.len())?.to_le_bytes());
        sizing.extend_from_slice(&count(self.calcs.values.len())?.to_le_bytes());
        sizing.extend_from_slice(&[0; 8]);
        let size_count = count(self.clamps.values.len() + self.calcs.values.len())?;
        for clamp in self.clamps.values {
            for length in clamp {
                sizing.extend_from_slice(&length.to_le_bytes());
            }
        }
        for calc in self.calcs.values {
            let (percent, viewport) = calc_flags(&calc);
            sizing.extend_from_slice(&[
                u8::try_from(calc.len()).map_err(|_| INVALID)?,
                u8::from(percent),
                u8::from(viewport),
                0,
            ]);
            for (tag, bits) in calc {
                sizing.extend_from_slice(&tag.to_le_bytes());
                sizing.extend_from_slice(&bits.to_le_bytes());
            }
        }
        let mut ink = Vec::new();
        for count in [
            count(self.inks.len())?,
            count(self.gradients.values.len())?,
            count(self.images.values.len())?,
            0,
        ] {
            ink.extend_from_slice(&count.to_le_bytes());
        }
        let ink_count =
            count(self.inks.len() + self.gradients.values.len() + self.images.values.len())?;
        for rgba in self.inks {
            for value in rgba {
                ink.extend_from_slice(&value.to_le_bytes());
            }
        }
        for gradient in self.gradients.values {
            ink.extend(gradient);
        }
        for image in self.images.values {
            ink.extend(image);
        }
        Ok(vec![
            Section {
                kind: SectionKind::SizingAndCalcPool,
                count: size_count,
                bytes: sizing,
            },
            Section {
                kind: SectionKind::InkAndGradient,
                count: ink_count,
                bytes: ink,
            },
        ])
    }
}

/// Only the vector determines wire order. HashMap checks equality on collisions.
#[derive(Debug)]
struct InternPool<T> {
    values: Vec<T>,
    indices: std::collections::HashMap<T, u32>,
}

impl<T> Default for InternPool<T> {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            indices: Default::default(),
        }
    }
}

impl<T: Eq + std::hash::Hash> InternPool<T> {
    fn truncate(&mut self, len: usize) {
        for item in self.values.drain(len..) {
            self.indices.remove(&item);
        }
    }
}

fn intern<T: Clone + Eq + std::hash::Hash>(
    entries: &mut InternPool<T>,
    value: T,
    max: u32,
) -> Result<u32, LoadError> {
    if let Some(index) = entries.indices.get(&value) {
        return Ok(*index);
    }
    let index = count(entries.values.len())?;
    if index > max {
        return Err(CAPACITY);
    }
    entries.indices.insert(value.clone(), index);
    entries.values.push(value);
    Ok(index)
}

fn record_field_types<'a>(types: &Types, expr: &'a Expr, name: &str) -> Option<&'a Expr> {
    let E::Composite { slots } = &expr.kind else {
        return None;
    };
    let (id, _) = types.field(expr.ty, name)?;
    slots
        .iter()
        .find(|(slot, _)| *slot == id)
        .map(|(_, value)| value)
}

pub(crate) fn variant_index_types(value: &Expr, variants: &[&str], types: &Types) -> Option<u8> {
    let index = if let E::Enum {
        variant,
        payload: None,
    } = &value.kind
    {
        let (member, _) = types.get(value.ty)?.members.get(usize::from(*variant))?;
        variants.iter().position(|n| n == member)?
    } else {
        let hash = scalar(value).filter(|_| value.ty == TY_U64_ID)?;
        variants
            .iter()
            .position(|n| blake3_64(n.as_bytes()) == hash)?
    };
    u8::try_from(index).ok()
}

fn nine_slice_types(types: &Types, record: &Expr) -> Result<Option<[f32; 4]>, LoadError> {
    if !matches!(record.kind, E::Composite { .. }) {
        return Ok(None);
    }
    let mut slices = [0.0; 4];
    for (slice, edge) in slices.iter_mut().zip(["top", "bottom", "start", "end"]) {
        let Some(value) = record_field_types(types, record, edge) else {
            continue;
        };
        let Some(absolute) = slice_pixels(value)? else {
            return Ok(None);
        };
        *slice = absolute;
    }
    Ok(Some(slices))
}

fn slice_pixels(expr: &Expr) -> Result<Option<f32>, LoadError> {
    if expr.ty == TY_INT_ID && scalar(expr) == Some(0) {
        return Ok(Some(0.0));
    }
    let Some(terms) = calc_terms(expr) else {
        return Ok(None);
    };
    let mut terms = terms.iter();
    let Some((&unit, &bits)) = terms.next() else {
        return Ok(Some(0.0));
    };
    if terms.next().is_some() {
        return Ok(None);
    }
    let pixels = f32::from_bits(bits);
    if pixels < 0.0 {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }
    // The ABI stores pixels with no unit tag. dp/rem/% and viewport lengths
    // require runtime inputs, so the binding keeps its expression path.
    Ok((unit == LEN_TAG_PX).then_some(pixels))
}

fn size_length(expr: &Expr) -> &Expr {
    if let E::Unary {
        opcode: OP_PURE_ARITH,
        mode: dag::ARITH_LENGTH_TO_SIZE,
        value,
    } = &expr.kind
    {
        value
    } else {
        expr
    }
}

enum ClampOperand {
    Raw(u64),
    Calc(CalcTerms),
}

fn clamp_operand(expr: &Expr, tokens: &LocalTokens) -> Result<Option<ClampOperand>, LoadError> {
    let expr = size_length(expr);
    if let Some(raw) = scalar(expr).filter(|_| matches!(expr.ty, TY_LENGTH_ID | TY_SIZE_SPEC_ID)) {
        return Ok(Some(ClampOperand::Raw(raw)));
    }
    if expr.ty == TY_LENGTH_ID
        && let E::Load {
            opcode: OP_LOAD_TOKEN,
            a,
            b,
        } = &expr.kind
        && *a >= 2
    {
        let (schema, slot, tag) = tokens.address(*a, *b, expr.ty)?;
        if tag != 1 {
            return Err(LoadError::TokenAbiMismatch);
        }
        return Ok(Some(ClampOperand::Raw(length_word(
            9,
            token_word(schema, slot),
        ))));
    }
    Ok(calc_terms(expr).map(ClampOperand::Calc))
}

fn token_word(schema: u8, slot: u16) -> u32 {
    u32::from(schema) << 16 | u32::from(slot)
}

fn length_word(tag: u32, bits: u32) -> u64 {
    u64::from(tag) << 32 | u64::from(bits)
}

fn calc_flags(terms: &CalcTerms) -> (bool, bool) {
    (
        terms.contains_key(&LENGTH_PERCENT),
        terms
            .keys()
            .any(|&tag| (LEN_TAG_VW..=LEN_TAG_VMAX).contains(&tag)),
    )
}

/// Normalize a constant length for both policy admission and pool emission.
pub(crate) fn calc_terms(expr: &Expr) -> Option<CalcTerms> {
    fn factor(expr: &Expr) -> Option<f32> {
        let bits = scalar(expr)?;
        let value = match expr.ty {
            TY_INT_ID => bits as i64 as f32,
            TY_NUMBER_ID | TY_RATIO_ID | TY_RATIO_SCALE_ID => f64::from_bits(bits) as f32,
            _ => return None,
        };
        value.is_finite().then_some(value)
    }

    // A shared length may be used with different signs and scales. Keep
    // coefficients local to the operand and apply each edge at its parent.
    let mut done = std::collections::HashMap::<_, BTreeMap<u32, f32>>::new();
    for node in expr.postorder() {
        if node.ty != TY_LENGTH_ID {
            continue;
        }
        let terms = |v: &Expr| done.get(&v.id());
        let mut values = if let Some(bits) = scalar(node) {
            let (tag, bits) = length_parts(bits);
            if !matches!(
                tag,
                LEN_TAG_PX | LEN_TAG_DP | LEN_TAG_REM | LENGTH_PERCENT | LEN_TAG_VW..=LEN_TAG_VMAX
            ) {
                return None;
            }
            BTreeMap::from([(tag, f32::from_bits(bits))])
        } else {
            match &node.kind {
                E::Binary {
                    opcode: OP_PURE_ARITH,
                    mode: mode @ (dag::ARITH_ADD | dag::ARITH_SUB),
                    left,
                    right,
                } => {
                    let mut sum = terms(left)?.clone();
                    for (&unit, &v) in terms(right)? {
                        *sum.entry(unit).or_default() +=
                            if *mode == dag::ARITH_ADD { v } else { -v };
                    }
                    sum
                }
                E::Binary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_MUL,
                    left,
                    right,
                } => {
                    let (length, number) = if left.ty == TY_LENGTH_ID {
                        (left, right)
                    } else {
                        (right, left)
                    };
                    let scale = factor(number)?;
                    let mut result = terms(length)?.clone();
                    for x in result.values_mut() {
                        *x *= scale;
                    }
                    result
                }
                E::Binary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_DIV,
                    left,
                    right,
                } => {
                    let divisor = factor(right).filter(|&v| v != 0.0)?;
                    let mut result = terms(left)?.clone();
                    for x in result.values_mut() {
                        *x /= divisor;
                    }
                    result
                }
                E::Unary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_NEG,
                    value,
                } => {
                    let mut result = terms(value)?.clone();
                    for x in result.values_mut() {
                        *x = -*x;
                    }
                    result
                }
                _ => return None,
            }
        };
        values.retain(|_, v| *v != 0.0);
        done.insert(node.id(), values);
    }
    let values = done.remove(&expr.id())?;
    if values.len() > 8 || values.values().any(|val| !val.is_finite()) {
        return None;
    }
    Some(
        values
            .into_iter()
            .map(|(tag, val)| (tag, val.to_bits()))
            .collect(),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Metric {
    FontFamily,
    FontSize,
    FontWeight,
    LineHeight,
    TextAlign,
    FontStyle,
    FontNumeric,
    LetterSpacing,
    Lang,
    OverflowWrap,
}

impl Metric {
    pub(crate) const ALL: [Self; 10] = [
        Self::FontFamily,
        Self::FontSize,
        Self::FontWeight,
        Self::LineHeight,
        Self::TextAlign,
        Self::FontStyle,
        Self::FontNumeric,
        Self::LetterSpacing,
        Self::Lang,
        Self::OverflowWrap,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::FontFamily => "font_family",
            Self::FontSize => "font_size",
            Self::FontWeight => "font_weight",
            Self::LineHeight => "line_height",
            Self::TextAlign => "text_align",
            Self::FontStyle => "font_style",
            Self::FontNumeric => "font_numeric",
            Self::LetterSpacing => "letter_spacing",
            Self::Lang => "lang",
            Self::OverflowWrap => "overflow_wrap",
        }
    }

    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.name() == name)
    }

    pub(crate) fn style_index(self) -> Option<u8> {
        let index = Self::ALL
            .into_iter()
            .filter(|&field| field != Self::TextAlign)
            .position(|field| field == self)?;
        u8::try_from(index).ok()
    }

    pub(crate) fn variants(self) -> &'static [&'static str] {
        match self {
            Self::TextAlign => &["start", "end", "left", "right", "center", "justify"],
            Self::FontStyle => &["normal", "italic"],
            Self::FontNumeric => &["proportional", "tabular"],
            Self::OverflowWrap => &["normal", "anywhere"],
            _ => &[],
        }
    }

    pub(crate) fn accepts_token_types(self, types: &Types, ty: u16, tag: u8) -> bool {
        match self {
            Self::FontFamily | Self::Lang => ty == TY_STRING_ID,
            Self::FontSize | Self::LetterSpacing => ty == TY_LENGTH_ID,
            Self::FontWeight => ty == TY_INT_ID,
            Self::LineHeight => matches!(ty, TY_RATIO_SCALE_ID | TY_LENGTH_ID),
            _ => {
                tag == SLOT_TYPE_TAG_DISCRETE_ENUM
                    && types.get(ty).is_some_and(|ty| {
                        ty.members
                            .iter()
                            .all(|(name, _)| self.variants().contains(&name.as_str()))
                    })
            }
        }
    }
}

// Each column is eight bytes: provenance, literal length unit or TextStyle
// member number, two zero bytes, then literal bits or a packed token address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MetricValue {
    #[default]
    Inherit,
    Literal {
        unit: u8,
        bits: u32,
    },
    Token(u32),
    TextStyleField {
        member: u8,
        address: u32,
    },
}

impl MetricValue {
    fn literal(self) -> Option<(u8, u32)> {
        if let Self::Literal { unit, bits } = self {
            Some((unit, bits))
        } else {
            None
        }
    }

    fn write(self, bytes: &mut Vec<u8>) {
        let (provenance, detail, bits) = match self {
            Self::Inherit => (fret_loader::METRIC_INHERIT, 0, 0),
            Self::Literal { unit, bits } => (fret_loader::METRIC_LITERAL, unit, bits),
            Self::Token(address) => (fret_loader::METRIC_TOKEN, 0, address),
            Self::TextStyleField { member, address } => {
                (fret_loader::METRIC_STYLE_FIELD, member, address)
            }
        };
        bytes.extend_from_slice(&[provenance, detail, 0, 0]);
        bytes.extend_from_slice(&bits.to_le_bytes());
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Metrics(pub(crate) [MetricValue; fret_loader::TEXT_METRIC_COLUMNS]);

impl Metrics {
    pub(crate) fn write(self, bytes: &mut Vec<u8>) {
        for field in self.0 {
            field.write(bytes);
        }
    }

    /// Project literal columns onto the loader's bounds verifier. Alignment
    /// and the provenance columns belong solely to TextMetrics.
    pub(crate) fn style_slots(self) -> [[u32; 4]; 4] {
        let fields = self.0.map(MetricValue::literal);
        let [
            family,
            size,
            weight,
            height,
            _,
            style,
            numeric,
            spacing,
            lang,
            wrap,
        ] = fields;
        let pm = [
            family, size, weight, height, style, numeric, spacing, lang, wrap,
        ]
        .into_iter()
        .enumerate()
        .fold(0u32, |mask, (i, v)| mask | (u32::from(v.is_some()) << i));
        let bits = |value: Option<(u8, u32)>| value.map_or(0, |(_, bits)| bits);
        let unit = |value: Option<(u8, u32)>| value.map_or(0, |(unit, _)| u32::from(unit));
        [
            [
                pm,
                bits(family),
                bits(weight) | (bits(lang) << 16),
                bits(style) | (bits(numeric) << 8) | (bits(wrap) << 16),
            ],
            [unit(size), bits(size), bits(height), 0],
            [unit(spacing), bits(spacing), 0, 0],
            [0; 4],
        ]
    }
}

impl Pools {
    fn metric_length(
        &mut self,
        value: &Expr,
        role: BundleRole,
    ) -> Result<Option<(u8, u32)>, LoadError> {
        if value.ty != TY_LENGTH_ID {
            return Ok(None);
        }
        let (tag, bits) = if let Some(bits) = scalar(value) {
            length_parts(bits)
        } else if let Some(terms) = calc_terms(value) {
            let mut iter = terms.iter();
            match (iter.next(), iter.next()) {
                (None, _) => (LEN_TAG_PX, 0),
                (Some((&tag, &bits)), None) => (tag, bits),
                _ => (LEN_TAG_STATIC_CALC, self.calc(terms, role)?),
            }
        } else {
            return Ok(None);
        };
        Ok(Some((u8::try_from(tag).map_err(|_| INVALID)?, bits)))
    }
}

pub(crate) fn resources(
    resources: &Resources,
    strings: &mut Strings,
) -> Result<Section, LoadError> {
    let has_face_indices = resources
        .fonts
        .iter()
        .any(|font| font.faces.iter().any(|&(_, face_index)| face_index != 0));
    let flags = if has_face_indices {
        ASSET_TABLE_FLAG_FACE_INDICES
    } else {
        0
    };
    let mut bytes = Vec::new();
    // 16-byte header: [asset_count, font_count, flags, reserved(0)].
    // When all font entries use face_index == 0, flags stays 0 and the wire layout
    // omits per-face indices for 100% byte-identical non-TTC output.
    bytes.extend_from_slice(&count(resources.assets.len())?.to_le_bytes());
    bytes.extend_from_slice(&count(resources.fonts.len())?.to_le_bytes());
    bytes.extend_from_slice(&flags.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    // Write in canonical allocation order. DAG constants and font references
    // already address these slots, so serialization must preserve their indices.
    for asset in &resources.assets {
        bytes.extend_from_slice(&asset.digest);
        bytes.extend_from_slice(&strings.id(&asset.path)?.to_le_bytes());
        let byte_len = match &asset.data {
            crate::model::resources::AssetData::Encoded(bytes) => count(bytes.len())?,
            crate::model::resources::AssetData::AtlasReference { byte_len } => *byte_len,
        };
        bytes.extend_from_slice(&byte_len.to_le_bytes());
        bytes.extend_from_slice(&asset.decoded_bytes.to_le_bytes());
        bytes.extend_from_slice(&[asset.kind, 0, 0, 0]);
    }
    for font in &resources.fonts {
        for lane in font.metrics {
            bytes.extend_from_slice(&lane.to_le_bytes());
        }
    }
    // Font records: [family_id, file_count, fallback_count], file_ids[file_count],
    // optional face_indices[file_count] (when flags & ASSET_TABLE_FLAG_FACE_INDICES != 0),
    // fallback_ids[fallback_count].
    for font in &resources.fonts {
        bytes.extend_from_slice(&strings.id(&font.family)?.to_le_bytes());
        bytes.extend_from_slice(&count(font.faces.len())?.to_le_bytes());
        bytes.extend_from_slice(&count(font.fallbacks.len())?.to_le_bytes());
        for &(id, _) in &font.faces {
            bytes.extend_from_slice(&id.to_le_bytes());
        }
        if has_face_indices {
            for &(_, face_index) in &font.faces {
                bytes.extend_from_slice(&face_index.to_le_bytes());
            }
        }
        for name in &font.fallbacks {
            bytes.extend_from_slice(&strings.id(name)?.to_le_bytes());
        }
    }
    Ok(Section {
        kind: SectionKind::AssetAndFontTable,
        count: count(resources.assets.len())?,
        bytes,
    })
}

#[test]
fn intern_preserves_first_seen_ids_across_collisions_and_rollback() -> Result<(), LoadError> {
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Collision(u32);
    impl std::hash::Hash for Collision {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            state.write_u8(0);
        }
    }
    let mut pool = InternPool::default();
    for (value, id) in [(9, 0), (2, 1), (9, 0), (7, 2), (2, 1)] {
        assert_eq!(intern(&mut pool, Collision(value), 2)?, id);
    }
    assert!(intern(&mut pool, Collision(4), 2).is_err());
    pool.truncate(1);
    assert_eq!(intern(&mut pool, Collision(7), 2)?, 1);
    assert_eq!(pool.values, [Collision(9), Collision(7)]);
    Ok(())
}

#[test]
fn shared_dag_length_coefficients_on_one_mib() -> Result<(), LoadError> {
    use crate::model::expr::{constant, length_bits};
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let length = |n| constant(TY_LENGTH_ID, length_bits(LEN_TAG_DP, n));
            let binary = |mode, left, right| {
                Expr::new(
                    TY_LENGTH_ID,
                    E::Binary {
                        opcode: OP_PURE_ARITH,
                        mode,
                        left,
                        right,
                    },
                )
            };
            let mut term = length(1.0);
            for _ in 0..30 {
                term = binary(dag::ARITH_ADD, term.clone(), term);
            }
            assert_eq!(
                calc_terms(&term),
                Some(BTreeMap::from([(LEN_TAG_DP, 1073741824f32.to_bits())]))
            );
            let mut value = binary(dag::ARITH_SUB, term.clone(), term);
            for _ in 0..8192 {
                value = binary(dag::ARITH_ADD, value, length(1.0));
            }
            let scale = constant(TY_INT_ID, 2);
            let product = binary(dag::ARITH_MUL, scale.clone(), value);
            let quotient = binary(dag::ARITH_DIV, product, scale);
            let neg = Expr::new(
                TY_LENGTH_ID,
                E::Unary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_NEG,
                    value: quotient,
                },
            );
            assert_eq!(
                calc_terms(&neg),
                Some(BTreeMap::from([(LEN_TAG_DP, (-8192f32).to_bits())]))
            );
        })
        .map_err(|_| INVALID)?
        .join()
        .map_err(|_| INVALID)
}
