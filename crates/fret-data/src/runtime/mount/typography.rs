//! Projection of the ABI's inheritable text metrics and leaf-only glyph paints.

use fret_core::{
    layout::Length,
    runtime::{LayoutNodeFlags as Flags, MetricField::Literal, TextMetrics},
    text::{Alignment, FontStyle, OverflowWrap, TextDecorationOverride, TextShadow, TextStroke},
};
use fret_loader::{SafeBytes, SectionKind, TextStyleTokenSlots, blake3_64, schema::BuiltinProp};
use smol_str::SmolStr;

use super::{
    FretBundle,
    rom::Binding,
    style::{Inputs, PixelUnits},
    vm,
};

const METRICS: [BuiltinProp; 10] = [
    BuiltinProp::FontFamily,
    BuiltinProp::FontSize,
    BuiltinProp::FontWeight,
    BuiltinProp::LineHeight,
    BuiltinProp::TextAlign,
    BuiltinProp::FontStyle,
    BuiltinProp::FontNumeric,
    BuiltinProp::LetterSpacing,
    BuiltinProp::Lang,
    BuiltinProp::OverflowWrap,
];
const ALIGNMENTS: [Alignment; 6] = [
    Alignment::Start,
    Alignment::End,
    Alignment::Left,
    Alignment::Right,
    Alignment::Center,
    Alignment::Justify,
];

#[derive(Default)]
pub(super) struct Typography {
    pub(super) metrics: TextMetrics,
    pub(super) overrides: Flags,
    pub(super) stroke: Option<TextStroke>,
    pub(super) shadow: Option<TextShadow>,
    pub(super) shadow_blur: f32,
    pub(super) gradient: Option<vm::GradientValue>,
    pub(super) decoration: TextDecorationOverride,
    pub(super) render_mode: Option<fret_render::TextRenderMode>,
    names: [Option<Option<SmolStr>>; 2],
}

/// A Mod rule or a Mod token read subjects the metric to Mod limits.
#[derive(Clone, Copy)]
pub(super) struct MetricSource<'a> {
    image: &'a FretBundle,
    role: fret_loader::BundleRole,
}
impl<'a> MetricSource<'a> {
    /// Combines the consumer role with active token provenance.
    pub(super) fn new(image: &'a FretBundle, input: &Inputs<'_>) -> Self {
        let role =
            if input.layer.is_some() || input.mod_token_read.is_some_and(std::cell::Cell::get) {
                fret_loader::BundleRole::Mod
            } else {
                image.header().role
            };
        Self { image, role }
    }
}

impl Typography {
    pub(super) fn names_published(&self) -> bool {
        self.names.iter().all(Option::is_none)
    }

    pub(super) fn publish_paints(&self, tree: &mut fret_core::UiTree, id: fret_core::NodeId) {
        tree.set_node_text_paints_with_blur(id, self.stroke, self.shadow, self.shadow_blur);
        tree.set_node_text_gradient(
            id,
            self.gradient.as_ref().map(|value| {
                super::paint::gradient_paint(value, fret_render::GradientColorSpace::Linear)
            }),
        );
        tree.set_node_text_decoration(id, (!self.decoration.is_empty()).then_some(self.decoration));
        tree.set_node_text_render_mode(id, self.render_mode);
    }

    pub(super) fn pooled(
        &mut self,
        bundle: &FretBundle,
        binding: Binding,
        input: &Inputs<'_>,
        tree: &mut vm::Scratch<'_>,
        units: PixelUnits,
    ) -> bool {
        if binding.pool != 5 {
            return false;
        }
        let Some(record) = metric_record(bundle, binding.handle) else {
            return false;
        };
        for (index, raw) in record.as_chunks::<8>().0.iter().enumerate() {
            let [provenance, detail, _, _, a, b, c, d] = *raw;
            let bits = u32::from_le_bytes([a, b, c, d]);
            match provenance {
                1 => self.literal(
                    index,
                    u32::from(detail),
                    bits,
                    MetricSource::new(bundle, input),
                    units,
                    tree,
                ),
                2 | 3 => {
                    let Some((token, image, pools)) = input.token((bits >> 16) as u16, bits as u16)
                    else {
                        continue;
                    };
                    let source = MetricSource::new(image, input);
                    let token = match token {
                        super::pools::TokenValue::Packed(token) => token,
                        super::pools::TokenValue::Text(text) => {
                            self.name(index, Some(text), tree);
                            continue;
                        }
                    };
                    if provenance == 3 {
                        if token.tag == 12
                            && let Some(style) = pools.text_styles.get(token.words[0] as usize)
                            && let Some((unit, bits)) = style_member(*style, detail)
                        {
                            self.literal(index, unit, bits, source, units, tree);
                        }
                    } else {
                        match (index, token.tag) {
                            (0 | 8, 9) => self.name(index, image.string(token.words[0]), tree),
                            (1 | 3 | 7, 1) => self.literal(
                                index,
                                token.words[1],
                                token.words[0],
                                source,
                                units,
                                tree,
                            ),
                            (2, 3) if token.bits() <= 1000 => {
                                self.literal(index, 0, token.words[0], source, units, tree)
                            }
                            (3, 5) => self.literal(
                                index,
                                0,
                                (f64::from_bits(token.bits()) as f32).to_bits(),
                                source,
                                units,
                                tree,
                            ),
                            (4 | 5 | 6 | 9, 11) => {
                                self.literal(index, 0, token.words[0], source, units, tree)
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn name(&mut self, index: usize, name: Option<&str>, tree: &mut vm::Scratch<'_>) {
        if index == 0 {
            if let Some(id) = name.and_then(|name| tree.tree().theme_font_family_id(name)) {
                self.metrics.font_family = Literal(id);
                self.overrides.insert(Flags::OVERRIDE_FONT_FAMILY);
                return;
            }
        } else {
            let non_empty = name.filter(|name| !name.is_empty());
            if let Some(id) = non_empty.and_then(|name| tree.tree().theme_locale_id(name)) {
                self.metrics.lang = Literal(Some(id));
                self.overrides.insert(Flags::OVERRIDE_LANG);
                return;
            }
            if non_empty.is_none() {
                self.metrics.lang = Literal(None);
                self.overrides.insert(Flags::OVERRIDE_LANG);
                return;
            }
        }
        let Some(tree) = tree.live() else {
            self.names[usize::from(index != 0)] = Some(name.map(Into::into));
            return;
        };
        if index == 0 {
            if let Some(id) = name.and_then(|name| tree.intern_theme_font_family(name)) {
                self.metrics.font_family = Literal(id);
                self.overrides.insert(Flags::OVERRIDE_FONT_FAMILY);
            }
        } else {
            self.metrics.lang = Literal(
                name.filter(|name| !name.is_empty())
                    .and_then(|name| tree.intern_theme_locale(name)),
            );
            self.overrides.insert(Flags::OVERRIDE_LANG);
        }
    }

    pub(super) fn publish_names(&mut self, tree: &mut fret_core::UiTree) {
        let mut tree = vm::Scratch::Live(tree);
        let [font, locale] = std::mem::take(&mut self.names);
        if let Some(name) = font {
            self.name(0, name.as_deref(), &mut tree);
        }
        if let Some(name) = locale {
            self.name(8, name.as_deref(), &mut tree);
        }
    }

    fn literal(
        &mut self,
        index: usize,
        unit: u32,
        bits: u32,
        source: MetricSource<'_>,
        units: PixelUnits,
        tree: &mut vm::Scratch<'_>,
    ) {
        let bundle = source.image;
        let flag = match index {
            0 => return self.name(index, bundle.font_family(bits), tree),
            1 | 7 => {
                let Some(length) = vm::LengthValue::from_pool(bundle, (unit, bits))
                    .and_then(|length| metric_length(length, units))
                else {
                    return;
                };
                if index == 1 {
                    self.metrics.font_size = Literal(length);
                    Flags::OVERRIDE_FONT_SIZE
                } else {
                    self.metrics.letter_spacing = Literal(length);
                    Flags::OVERRIDE_LETTER_SPACING
                }
            }
            2 if (1..=1000).contains(&bits) => {
                self.metrics.font_weight = Literal(bits as f32);
                Flags::OVERRIDE_FONT_WEIGHT
            }
            3 if unit != TextStyleTokenSlots::LINE_HEIGHT_TAG_RATIO => {
                let Some(px) = vm::LengthValue::from_pool(bundle, (unit, bits))
                    .filter(|v| !v.has_percent())
                    .and_then(|v| units.for_font().pixels(v))
                    .filter(|&px| fret_loader::valid_line_height_pixels(source.role, px))
                else {
                    return;
                };
                if !self.metrics.set_absolute_line_height(px) {
                    return;
                }
                Flags::OVERRIDE_LINE_HEIGHT
            }
            3 => {
                let height = f32::from_bits(bits);
                if !height.is_finite()
                    || height <= 0.0
                    || (source.role == fret_loader::BundleRole::Mod
                        && !(0.8..=3.).contains(&height))
                {
                    return;
                }
                self.metrics.line_height =
                    Literal(fret_core::text::LineHeight::FontSizeRelative(height));
                Flags::OVERRIDE_LINE_HEIGHT
            }
            4 => {
                let Some(&align) = ALIGNMENTS.get(bits as usize) else {
                    return;
                };
                self.metrics.text_align = Literal(align);
                Flags::OVERRIDE_TEXT_ALIGN
            }
            5 if bits <= 1 => {
                self.metrics.font_style = Literal(if bits == 0 {
                    FontStyle::Normal
                } else {
                    FontStyle::Italic
                });
                Flags::OVERRIDE_FONT_STYLE
            }
            6 if bits <= 1 => {
                self.metrics.font_numeric = Literal(bits == 1);
                Flags::OVERRIDE_FONT_NUMERIC
            }
            8 => {
                return self.name(
                    index,
                    u16::try_from(bits).ok().and_then(|id| bundle.locale(id)),
                    tree,
                );
            }
            9 if bits <= 1 => {
                self.metrics.overflow_wrap = Literal(if bits == 0 {
                    OverflowWrap::Normal
                } else {
                    OverflowWrap::Anywhere
                });
                Flags::OVERRIDE_OVERFLOW_WRAP
            }
            _ => return,
        };
        self.overrides.insert(flag);
    }

    pub(super) fn selected_style(
        &mut self,
        address: u64,
        input: &Inputs<'_>,
        units: PixelUnits,
        tree: &mut vm::Scratch<'_>,
    ) -> Option<()> {
        let schema = u16::try_from(address >> 16).ok()?;
        let (token, image, pools) = input.token(schema, address as u16)?;
        let token = token.packed()?;
        (token.tag == 12).then_some(())?;
        let style = *pools.text_styles.get(token.words[0] as usize)?;
        let mut present = style.present_mask();
        while present != 0 {
            let member = present.trailing_zeros() as u8;
            present &= present - 1;
            let (unit, bits) = style_member(style, member)?;
            let index = usize::from(member) + usize::from(member >= 4);
            self.literal(
                index,
                unit,
                bits,
                MetricSource::new(image, input),
                units,
                tree,
            );
        }
        Some(())
    }

    pub(super) fn evaluated(
        &mut self,
        prop: BuiltinProp,
        value: vm::ValueRef<'_>,
        source: MetricSource<'_>,
        units: PixelUnits,
        tree: &mut vm::Scratch<'_>,
    ) {
        if prop == BuiltinProp::TextStyle {
            // Anonymous structural literals are not interned tokens.
            for (member, &prop) in METRICS
                .iter()
                .filter(|&&prop| prop != BuiltinProp::TextAlign)
                .enumerate()
            {
                if let Some(field) = value.field(member) {
                    self.evaluated(prop, field, source, units, tree);
                }
            }
            return;
        }
        let Some(index) = METRICS.iter().position(|&metric| metric == prop) else {
            return;
        };
        let variant = |names: &[&str]| {
            let hash = value.as_u64()?;
            names
                .iter()
                .position(|name| blake3_64(name.as_bytes()) == hash)
                .map(|i| i as u32)
        };
        let pair = match index {
            0 | 8 => {
                let resolved = value
                    .as_text()
                    .and_then(|text| text.resolve(tree, source.image.text_bytes()));
                if index == 0 {
                    if let Some(id) =
                        resolved.and_then(|name| tree.tree().theme_font_family_id(name))
                    {
                        self.metrics.font_family = Literal(id);
                        self.overrides.insert(Flags::OVERRIDE_FONT_FAMILY);
                        return;
                    }
                } else {
                    let non_empty = resolved.filter(|name| !name.is_empty());
                    if let Some(id) = non_empty.and_then(|name| tree.tree().theme_locale_id(name)) {
                        self.metrics.lang = Literal(Some(id));
                        self.overrides.insert(Flags::OVERRIDE_LANG);
                        return;
                    }
                    if non_empty.is_none() {
                        self.metrics.lang = Literal(None);
                        self.overrides.insert(Flags::OVERRIDE_LANG);
                        return;
                    }
                }
                let owned = resolved.map(smol_str::SmolStr::new);
                return self.name(index, owned.as_deref(), tree);
            }
            3 if value.as_length().is_some() => {
                if let Some(length) = value.as_length()
                    && (if length.is_calc() {
                        value
                            .with_calc_program(length, units.density, |ops| {
                                !ops.iter().any(|op| {
                                    matches!(
                                        op,
                                        fret_core::layout::CalcOp::Length(Length::Percent(_))
                                    )
                                })
                            })
                            .unwrap_or(false)
                    } else {
                        !length.has_percent()
                    })
                    && let Some(px) = units.for_font().value_pixels(value)
                    && fret_loader::valid_line_height_pixels(source.role, px)
                    && self.metrics.set_absolute_line_height(px)
                {
                    self.overrides.insert(Flags::OVERRIDE_LINE_HEIGHT);
                }
                return;
            }
            1 | 7 => {
                let Some(length) = value.as_length() else {
                    return;
                };
                let projected = if length.is_calc() {
                    units.for_font().value_pixels(value).map(Length::Px)
                } else {
                    metric_length(length, units)
                };
                if let Some(length) = projected {
                    if index == 1 {
                        self.metrics.font_size = Literal(length);
                        self.overrides.insert(Flags::OVERRIDE_FONT_SIZE);
                    } else {
                        self.metrics.letter_spacing = Literal(length);
                        self.overrides.insert(Flags::OVERRIDE_LETTER_SPACING);
                    }
                }
                return;
            }
            2 => value.as_i64().and_then(|n| u32::try_from(n).ok()),
            3 => value.as_f64().map(|n| (n as f32).to_bits()),
            4 => variant(&["start", "end", "left", "right", "center", "justify"]),
            5 => variant(&["normal", "italic"]),
            6 => variant(&["proportional", "tabular"]),
            9 => variant(&["normal", "anywhere"]),
            _ => None,
        };
        if let Some(bits) = pair {
            self.literal(index, 0, bits, source, units, tree);
        }
    }
}

fn metric_record(bundle: &FretBundle, id: u32) -> Option<&[u8]> {
    use fret_loader::{TEXT_METRIC_RECORD_LEN, TEXT_METRICS_HEADER_LEN};
    let offset = (id as usize)
        .checked_mul(TEXT_METRIC_RECORD_LEN)?
        .checked_add(TEXT_METRICS_HEADER_LEN)?;
    SafeBytes::new(bundle.section(SectionKind::TextMetricsPool)?)
        .slice(offset, TEXT_METRIC_RECORD_LEN)
}

pub(super) fn metric_tokens(
    bundle: &FretBundle,
    binding: Binding,
) -> impl Iterator<Item = (u16, u16)> {
    (binding.pool == 5)
        .then(|| metric_record(bundle, binding.handle))
        .flatten()
        .into_iter()
        .flat_map(|record| record.as_chunks::<8>().0)
        .filter_map(|&[provenance, _, _, _, a, b, c, d]| {
            matches!(
                provenance,
                fret_loader::METRIC_TOKEN | fret_loader::METRIC_STYLE_FIELD
            )
            .then_some((u16::from_le_bytes([c, d]), u16::from_le_bytes([a, b])))
        })
}

fn style_member(style: TextStyleTokenSlots, member: u8) -> Option<(u32, u32)> {
    if style.present_mask() & (1 << member) == 0 {
        return None;
    }
    Some(match member {
        0 => (0, style.font_family_id()),
        1 => style.font_size_parts(),
        2 => (0, u32::from(style.font_weight())),
        3 => style.line_height_parts(),
        4 => (0, u32::from(style.font_style())),
        5 => (0, u32::from(style.font_numeric())),
        6 => style.letter_spacing_parts(),
        7 => (0, u32::from(style.locale_id())),
        8 => (0, u32::from(style.overflow_wrap())),
        _ => return None,
    })
}

fn metric_length(length: vm::LengthValue, units: PixelUnits) -> Option<Length> {
    match length.to_core(units.density) {
        Some(Length::Percent(_)) | None => units.for_font().pixels(length).map(Length::Px),
        length => length,
    }
}
