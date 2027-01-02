use fret_render::{
    BackgroundClip, BorderColors, BorderStyle, BorderWidths, BoxShadow, Color, Corners,
    GradientColorSpace, GradientStop, GradientView, MAX_BOX_SHADOWS, MAX_GRADIENT_STOPS, PixelSnap,
    QuadDecorationView, QuadPattern, Rect,
};

use super::instances::{QuadContour, Word, corner_exponent_bits, unit_opacity};
use super::{Bounds, Matrix, affine_xy};

const SIMPLE_PRIMITIVE_FLAG: u32 = 1;
const OUTSET_AA_FLAG: u32 = 2;
const RING_FLAG: u32 = 4;
const PROJECTED_AA_FLAG: u32 = 8;
const PATTERN_SHIFT: u32 = 4;
const INDEXED_GRADIENT_FLAG: u32 = 1 << 6;
const DASHED_FLAG: u32 = 1;
const PADDING_BOX_CLIP_FLAG: u32 = 2;
const PER_SIDE_BORDER_COLOR_FLAG: u32 = 1 << 14;
const BORDER_GRADIENT_FLAG: u32 = 1 << 15;

pub(super) fn requires_full_quad(flags: u32, scroll_or_ring: u32) -> bool {
    (flags >> PATTERN_SHIFT) & 3 != 0 || (scroll_or_ring != 0 && flags & RING_FLAG == 0)
}

pub(super) fn decoration_kind(flags: u32, header: Word, ring_clip_is_rect: bool) -> u32 {
    use super::UsedPipelines as P;
    const SINGLE_OUTER: u32 = 1 << 2;
    const LINEAR: u32 = 1 << 6;
    const STOP_COUNT: u32 = 0xf << 8;
    const COLOR_SPACE: u32 = 3 << 12;
    // Whitelist only the low shadow-count bit. Inset and XY spread masks,
    // additional shadows, radial/conic fills and border paint require the full entry.
    const BASIC: u32 = PADDING_BOX_CLIP_FLAG | SINGLE_OUTER | LINEAR | STOP_COUNT | COLOR_SPACE;
    let packed = header[2];
    if flags & RING_FLAG != 0 {
        // Only a standalone inner outline shares its outer edge with the box.
        let width = f32::from_bits(header[0]);
        return if packed == 0 && width > 0.0 && f32::from_bits(header[1]) == -width {
            if ring_clip_is_rect {
                P::DECORATED_FLAT
            } else {
                P::DECORATED_QUAD
            }
        } else {
            P::QUAD
        };
    }
    if packed & !BASIC != 0 || packed & COLOR_SPACE == COLOR_SPACE {
        P::QUAD
    } else if packed == SINGLE_OUTER {
        P::SHADOW_QUAD
    } else if packed & SINGLE_OUTER != 0 {
        P::DECORATED_QUAD
    } else {
        P::DECORATED_FLAT
    }
}

pub(super) struct PackedQuadStyle<'a> {
    pub(super) effects: [f32; 4],
    pub(super) contour: Option<QuadContour>,
    pub(super) decoration: Option<PackedDecoration<'a>>,
}

impl PackedQuadStyle<'_> {
    #[inline]
    pub(super) fn has_ring(&self) -> bool {
        self.effects[1].to_bits() & RING_FLAG != 0
    }

    /// Bounds the local paint during prepare using the nominal screen scale.
    #[inline]
    pub(super) fn padded_bounds(
        &self,
        bounds: Rect,
        scale: f32,
        transform: &Matrix,
    ) -> Option<Bounds> {
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return None;
        }
        let [_, bits, _, mut pad] = self.effects;
        let flags = bits.to_bits();
        if flags & OUTSET_AA_FLAG != 0 {
            pad += 1.5 / scale.max(0.00001);
        }
        let [pad_x, pad_y] = if flags & PROJECTED_AA_FLAG != 0 && affine_xy(*transform) {
            projected_padding(scale, transform).map(|extra| pad + extra)
        } else {
            [pad; 2]
        };
        let min = [bounds.x - pad_x, bounds.y - pad_y];
        let max = [
            bounds.x + bounds.width + pad_x,
            bounds.y + bounds.height + pad_y,
        ];
        [bounds.width + 2.0 * pad_x, bounds.height + 2.0 * pad_y]
            .into_iter()
            .chain(min)
            .chain(max)
            .all(f32::is_finite)
            .then_some(Bounds { min, max })
    }
}

fn projected_padding(scale: f32, transform: &Matrix) -> [f32; 2] {
    let [x, y, ..] = transform;
    let [xx, xy, yx, yy] = [x[0], x[1], y[0], y[1]].map(f64::from);
    let area = (xx * yy - xy * yx).abs();
    if area == 0.0 {
        return [0.0; 2];
    }
    // An axis's normal scale is the projected area divided by the other axis's length.
    let margin = 1.5 / (area * f64::from(scale));
    let pad = [
        (yx.hypot(yy) * margin) as f32,
        (xx.hypot(xy) * margin) as f32,
    ];
    if pad.into_iter().all(f32::is_finite) {
        pad
    } else {
        [0.0; 2]
    }
}

#[inline]
pub(super) fn plain_quad_style(opacity: f32) -> [f32; 4] {
    [
        0.0,
        f32::from_bits(SIMPLE_PRIMITIVE_FLAG),
        unit_opacity(opacity),
        0.0,
    ]
}

#[derive(Default)]
pub(super) struct QuadRasterStyle {
    pub snap: Option<PixelSnap>,
    pub projected: bool,
    pub subpixel_edges: bool,
    pub indexed_gradient: bool,
    pub corner_smoothing: f32,
    pub pattern: QuadPattern,
}

#[inline]
pub(super) fn pack_quad_style(
    mut border_color: Color,
    border_width: BorderWidths,
    corners: Corners,
    opacity: f32,
    decoration: Option<(QuadDecorationView<'_>, bool)>,
    QuadRasterStyle {
        snap,
        projected,
        subpixel_edges,
        indexed_gradient,
        corner_smoothing,
        pattern,
    }: QuadRasterStyle,
) -> PackedQuadStyle<'_> {
    let opacity = unit_opacity(opacity);
    let widths = border_width.0.map(|width| finite_length(width).max(0.0));
    let radii = [
        corners.top_left,
        corners.top_right,
        corners.bottom_right,
        corners.bottom_left,
    ]
    .map(|radius| finite_length(radius).max(0.0));
    let mut pad = 0.0;
    let mut flags = if projected { PROJECTED_AA_FLAG } else { 0 };
    let mut extra = None;
    if let Some((decoration, ring_visible)) = decoration {
        let (ring_width, ring_offset) = decoration.ring_geometry(snap);
        let ring = if ring_visible {
            premultiplied(decoration.ring_color)
        } else {
            [0.0; 4]
        };
        let (ring, ring_width, ring_offset) = if ring_width > 0.0 && ring[3] > 0.0 {
            flags |= RING_FLAG;
            (ring, ring_width, ring_offset)
        } else {
            ([0.0; 4], 0.0, 0.0)
        };
        let shadows = &decoration.shadows[..decoration.shadows.len().min(MAX_BOX_SHADOWS)];
        pad = shadows
            .iter()
            .fold((ring_offset + ring_width).max(0.0), |pad, shadow| {
                pad.max(shadow.outer_outset())
            });
        let border_gradient = decoration
            .border_gradient
            .filter(|gradient| !gradient.stops().is_empty());
        let border_colors = decoration.border_colors.filter(|colors| {
            if border_gradient.is_some() {
                return false;
            }
            // Both arrays use the physical order left, right, top, bottom.
            let mut active = widths
                .into_iter()
                .zip(colors.to_array())
                .filter_map(|(width, color)| (width > 0.0).then_some(color));
            let Some(first) = active.next() else {
                return false;
            };
            if active.any(|color| color.to_array() != first.to_array()) {
                return true;
            }
            // Contours use straight alpha. The shader premultiplies this color.
            border_color = sanitized_color(first);
            false
        });
        let features = (u32::from(decoration.border_style == BorderStyle::Dashed) * DASHED_FLAG)
            | (u32::from(decoration.background_clip == BackgroundClip::PaddingBox)
                * PADDING_BOX_CLIP_FLAG)
            | (u32::from(border_colors.is_some()) * PER_SIDE_BORDER_COLOR_FLAG)
            | (u32::from(border_gradient.is_some()) * BORDER_GRADIENT_FLAG);
        let gradient = decoration
            .gradient
            .filter(|gradient| !gradient.stops().is_empty());
        if features != 0 || ring_width > 0.0 || !shadows.is_empty() || gradient.is_some() {
            extra = Some(PackedDecoration {
                ring,
                ring_width,
                ring_offset,
                features,
                border_colors,
                shadows,
                gradient,
                border_gradient,
                snap,
            });
        }
    }
    let has_contour = widths != [0.0; 4] || radii != [0.0; 4];
    let has_pattern = !pattern.is_solid();
    // A fractional viewport can expose partial coverage even when zero-width
    // borders need neither contour nor decoration words.
    let has_border_colors = decoration
        .as_ref()
        .is_some_and(|(d, _)| d.border_colors.is_some());
    let analytic = has_contour
        || has_border_colors
        || extra.is_some()
        || indexed_gradient
        || has_pattern
        || subpixel_edges;
    // An unsnapped contour or procedural pattern can cover a pixel whose center lies outside the quad.
    if !projected
        && (pad > 0.0 || flags & RING_FLAG != 0 || has_pattern || snap.is_none() && analytic)
    {
        flags |= OUTSET_AA_FLAG;
    }
    if !projected && !analytic {
        flags |= SIMPLE_PRIMITIVE_FLAG;
    }
    if indexed_gradient {
        flags |= INDEXED_GRADIENT_FLAG;
    }
    let pattern_word = if has_pattern {
        flags |= pattern.pattern_id() << PATTERN_SHIFT;
        f32::from_bits(pattern.pack_params())
    } else {
        0.0
    };
    if radii != [0.0; 4] {
        flags |= corner_exponent_bits(corner_smoothing);
    }
    PackedQuadStyle {
        effects: [pattern_word, f32::from_bits(flags), opacity, pad],
        contour: has_contour.then_some(QuadContour {
            border_color: border_color.to_array(),
            widths,
            radii,
        }),
        decoration: extra,
    }
}

pub(super) struct PackedDecoration<'a> {
    ring: [f32; 4],
    ring_width: f32,
    ring_offset: f32,
    features: u32,
    border_colors: Option<BorderColors>,
    shadows: &'a [BoxShadow],
    gradient: Option<GradientView<'a>>,
    border_gradient: Option<GradientView<'a>>,
    snap: Option<PixelSnap>,
}

impl PackedDecoration<'_> {
    pub(super) fn write(&self, words: &mut Vec<Word>) {
        let inset_mask = self
            .shadows
            .iter()
            .enumerate()
            .fold(0, |mask, (index, shadow)| {
                mask | (u32::from(shadow.inset()) << index)
            });
        let base = words.len();
        words.push(self.ring.map(f32::to_bits));
        words.push([self.ring_width.to_bits(), self.ring_offset.to_bits(), 0, 0]);
        let gradient_meta = self
            .gradient
            .map_or(0, |gradient| write_gradient(words, gradient));
        let gradient_words = (words.len() - base - 2) as u32;
        words[base + 1][2] =
            self.features | ((self.shadows.len() as u32) << 2) | gradient_meta | (inset_mask << 16);
        words[base + 1][3] = gradient_words;
        for (index, shadow) in self.shadows.iter().enumerate() {
            let shadow = shadow.resolve(self.snap);
            let [spread_x, spread_y] = shadow.spread();
            // An anisotropically snapped hard inset uses the blur word for its Y spread.
            let blur_or_spread_y = if spread_x != spread_y {
                words[base + 1][2] |= 1 << (24 + index);
                spread_y
            } else {
                shadow.blur()
            };
            words.push(premultiplied(shadow.color()).map(f32::to_bits));
            words.push(
                [
                    shadow.offset()[0],
                    shadow.offset()[1],
                    blur_or_spread_y,
                    spread_x,
                ]
                .map(f32::to_bits),
            );
        }
        if let Some(colors) = self.border_colors {
            words.extend(
                colors
                    .to_array()
                    .map(|color| premultiplied(color).map(f32::to_bits)),
            );
        }
        if let Some(gradient) = self.border_gradient {
            let header = words.len();
            words.push([0; 4]);
            words[header][0] = write_gradient(words, gradient);
        }
    }
}

pub(super) fn write_gradient(words: &mut Vec<Word>, gradient: GradientView<'_>) -> u32 {
    let center_coord = |value: f32| {
        if value.is_finite() {
            finite_length(value)
        } else {
            0.5
        }
    };
    let (kind, params) = match gradient {
        GradientView::Linear { angle, .. } => {
            let (sin, cos) = finite_length(angle).sin_cos();
            (1, [cos, sin, 0.0, 0.0])
        }
        GradientView::Radial { center, radius, .. } => {
            let [cx, cy] = center.map(center_coord);
            let [rx, ry] = radius.map(|value| {
                if value.is_finite() {
                    finite_length(value).max(0.00001)
                } else {
                    0.5
                }
            });
            (2, [cx, cy, rx, ry])
        }
        GradientView::Conic {
            center,
            start_angle,
            ..
        } => {
            let [cx, cy] = center.map(center_coord);
            let turns = (finite_length(start_angle) / std::f32::consts::TAU).rem_euclid(1.0);
            (3, [cx, cy, turns, 0.0])
        }
    };
    let space = gradient.color_space();
    let space_bits = match space {
        GradientColorSpace::Linear => 0,
        GradientColorSpace::Srgb => 1,
        GradientColorSpace::Oklab => 2,
        GradientColorSpace::Oklch => 3,
    };
    let mut sorted = [GradientStop {
        color: Color::TRANSPARENT,
        offset: 0.0,
    }; MAX_GRADIENT_STOPS];
    let count = gradient.stops().len().min(MAX_GRADIENT_STOPS);
    let stops = &mut sorted[..count];
    stops.copy_from_slice(&gradient.stops()[..count]);
    for stop in stops.iter_mut() {
        stop.offset = unit_opacity(stop.offset) + 0.0;
    }
    stops.sort_by(|left, right| left.offset.total_cmp(&right.offset));
    words.push(params.map(f32::to_bits));
    words.extend(
        stops
            .iter()
            .map(|stop| gradient_color(stop.color, space).map(f32::to_bits)),
    );
    words.extend(stops.chunks(4).map(|chunk| {
        let mut offsets = [0; 4];
        for (offset, stop) in offsets.iter_mut().zip(chunk) {
            *offset = stop.offset.to_bits();
        }
        offsets
    }));
    (kind << 6) | ((count as u32) << 8) | (space_bits << 12)
}

fn gradient_color(color: Color, space: GradientColorSpace) -> [f32; 4] {
    let alpha = unit_opacity(color.a);
    if alpha == 0.0 {
        return [0.0; 4];
    }
    let rgb = [color.r, color.g, color.b].map(|value| if value.is_finite() { value } else { 0.0 });
    let rgb = match space {
        GradientColorSpace::Linear => rgb,
        GradientColorSpace::Srgb => rgb.map(|value| {
            if value <= 0.003_130_8 {
                12.92 * value
            } else {
                1.055 * value.powf(1.0 / 2.4) - 0.055
            }
        }),
        GradientColorSpace::Oklab => linear_to_oklab(rgb),
        GradientColorSpace::Oklch => fret_render::oklch_gradient_stop(rgb),
    };
    [rgb[0] * alpha, rgb[1] * alpha, rgb[2] * alpha, alpha]
}

fn linear_to_oklab([red, green, blue]: [f32; 3]) -> [f32; 3] {
    let light = (0.412_221_46 * red + 0.536_332_55 * green + 0.051_445_995 * blue).cbrt();
    let medium = (0.211_903_5 * red + 0.680_699_5 * green + 0.107_396_96 * blue).cbrt();
    let short = (0.088_302_46 * red + 0.281_718_85 * green + 0.629_978_7 * blue).cbrt();
    [
        0.210_454_26 * light + 0.793_617_8 * medium - 0.004_072_047 * short,
        1.977_998_5 * light - 2.428_592_2 * medium + 0.450_593_7 * short,
        0.025_904_037 * light + 0.782_771_77 * medium - 0.808_675_77 * short,
    ]
}

fn finite_length(value: f32) -> f32 {
    // The padded span can include twice the sum of three blur lengths, offset and spread.
    if (12.0 * value).is_finite() {
        value
    } else {
        0.0
    }
}

fn sanitized_color(color: Color) -> Color {
    let [r, g, b] = [color.r, color.g, color.b].map(|v| if v.is_finite() { v } else { 0.0 });
    Color::from_linear(r, g, b, unit_opacity(color.a))
}

fn premultiplied(color: Color) -> [f32; 4] {
    let Color { r, g, b, a } = sanitized_color(color);
    [r * a, g * a, b * a, a]
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::{Affine2d, Gradient, QuadDecoration};

    fn words_for(decoration: &QuadDecoration) -> Vec<Word> {
        let mut words = Vec::new();
        if let Some(decoration) = pack_quad_style(
            Color::WHITE,
            BorderWidths::all(2.0),
            Corners::default(),
            1.0,
            Some((decoration.as_view(), true)),
            QuadRasterStyle::default(),
        )
        .decoration
        {
            decoration.write(&mut words);
        }
        words
    }

    #[test]
    fn decoration_abi_packs_a_sorted_gradient_before_the_complete_shadow_stack() {
        let decoration = QuadDecoration::default().with(|decoration| {
            decoration.ring_width = 2.0;
            decoration.ring_offset = 1.0;
            decoration.ring_color = Color::WHITE.modulate_alpha(0.25);
            decoration.background_clip = BackgroundClip::PaddingBox;
            decoration.border_style = BorderStyle::Dashed;
            decoration.border_colors = None;
            decoration.gradient = Some(Gradient::Radial {
                center: [0.25, 0.75],
                radius: [0.5, 0.25],
                stops: [
                    (1.5, Color::WHITE),
                    (0.5, Color::BLACK),
                    (-1.0, Color::WHITE.modulate_alpha(0.0)),
                    (0.5, Color::WHITE),
                    (0.2, Color::BLACK),
                ]
                .map(|(offset, color)| GradientStop { offset, color })
                .into_iter()
                .collect(),
                color_space: GradientColorSpace::Srgb,
            });
            decoration.shadows = (0..MAX_BOX_SHADOWS)
                .map(|index| {
                    BoxShadow::default()
                        .with_offset([0.0, index as f32 + 1.0])
                        .with_blur(-0.0)
                        .with_color(Color::WHITE.modulate_alpha(0.5))
                        .with_inset(index % 2 == 1)
                })
                .collect();
        });
        let words = words_for(&decoration);
        let meta = 0b1010_1010 << 16 | 1 << 12 | 5 << 8 | 2 << 6 | 8 << 2 | 3;
        assert_eq!(words.len(), 2 + 8 + MAX_BOX_SHADOWS * 2);
        assert_eq!(words[0].map(f32::from_bits), [0.25; 4]);
        assert_eq!(words[1], [2.0_f32.to_bits(), 1.0_f32.to_bits(), meta, 8]);
        assert_eq!(words[2].map(f32::from_bits), [0.25, 0.75, 0.5, 0.25]);
        assert_eq!(words[3], [0; 4]);
        assert_eq!(words[5].map(f32::from_bits), [0.0, 0.0, 0.0, 1.0]);
        assert!((f32::from_bits(words[6][0]) - 1.0).abs() < 1e-6);
        assert_eq!(words[8].map(f32::from_bits), [0.0, 0.2, 0.5, 0.5]);
        assert_eq!(words[9].map(f32::from_bits), [1.0, 0.0, 0.0, 0.0]);
        let (shadows, remainder) = words[10..].as_chunks::<2>();
        assert!(remainder.is_empty());
        for (index, pair) in shadows.iter().enumerate() {
            assert_eq!(pair[0].map(f32::from_bits), [0.5; 4]);
            assert_eq!(pair[1], [0, (index as f32 + 1.0).to_bits(), 0, 0]);
        }
    }

    #[test]
    fn decoration_tiers_reject_complex_paint_and_non_outer_shadows() {
        use super::super::UsedPipelines as P;
        let kind = |packed| decoration_kind(0, [0, 0, packed, 0], true);
        assert_eq!(kind(4), P::SHADOW_QUAD);
        let outline = |offset: f32, packed, rect_clip| {
            decoration_kind(
                RING_FLAG,
                [2f32.to_bits(), offset.to_bits(), packed, 0],
                rect_clip,
            )
        };
        assert_eq!(outline(-2., 0, true), P::DECORATED_FLAT);
        assert_eq!(outline(-2., 0, false), P::DECORATED_QUAD);
        assert_eq!(outline(-1., 0, true), P::QUAD);
        assert_eq!(outline(-2., 4, true), P::QUAD);
        assert!(!requires_full_quad(RING_FLAG, 6));
        assert!(requires_full_quad(0, 6));
        for packed in [2, 0x240, 0x1240, 0x2240, 0x2242] {
            assert_eq!(kind(packed), P::DECORATED_FLAT);
        }
        for packed in [6, 0x244, 0x1244, 0x2246] {
            assert_eq!(kind(packed), P::DECORATED_QUAD);
        }
        for feature in [
            DASHED_FLAG,
            8,
            1 << 16,
            1 << 24,
            0x280,
            0x2c0,
            0x3240,
            PER_SIDE_BORDER_COLOR_FLAG,
            BORDER_GRADIENT_FLAG,
        ] {
            assert_eq!(kind(feature | 4), P::QUAD);
            assert_eq!(kind(feature | 0x2246), P::QUAD);
        }
    }

    #[test]
    fn only_active_border_colors_need_decoration_words() {
        let colors = BorderColors {
            left: Color::BLACK,
            right: Color::WHITE,
            top: Color::TRANSPARENT,
            bottom: Color::WHITE.modulate_alpha(0.5),
        };
        let decoration = QuadDecoration::default().with(|d| d.border_colors = Some(colors));
        let pack = |widths| {
            pack_quad_style(
                Color::BLACK,
                BorderWidths(widths),
                Corners::all(4.),
                1.,
                Some((decoration.as_view(), true)),
                QuadRasterStyle::default(),
            )
        };
        assert!(pack([0.; 4]).decoration.is_none());
        for (index, color) in colors.to_array().into_iter().enumerate() {
            let mut widths = [0.; 4];
            widths[index] = 2.;
            let style = pack(widths);
            assert_eq!(style.contour.unwrap().border_color, color.to_array());
            assert!(style.decoration.is_none());
        }
        let mut words = Vec::new();
        pack([0., 1., 0., 2.]).decoration.unwrap().write(&mut words);
        assert_eq!(words.len(), 6);
        assert_eq!(words[1][2], PER_SIDE_BORDER_COLOR_FLAG);
        assert_eq!(
            &words[2..],
            &colors
                .to_array()
                .map(|c| premultiplied(c).map(f32::to_bits))
        );
    }

    #[test]
    fn folded_border_sanitizes_straight_color_before_shader_premultiplication() {
        for (color, expected) in [
            (Color::from_linear(0., 0., 0., -1.), [0.; 4]),
            (Color::from_linear(2., 0., 0., 1.5), [2., 0., 0., 1.]),
            (
                Color::from_linear(f32::NAN, 1., f32::INFINITY, 0.5),
                [0., 1., 0., 0.5],
            ),
            (Color::from_linear(f32::NAN, 0., 0., 0.), [0.; 4]),
        ] {
            let decoration = QuadDecoration::default().with(|d| {
                d.border_colors = Some(BorderColors {
                    left: color,
                    ..BorderColors::uniform(Color::WHITE)
                });
            });
            let style = pack_quad_style(
                Color::WHITE,
                BorderWidths([2., 0., 0., 0.]),
                Corners::default(),
                1.,
                Some((decoration.as_view(), true)),
                QuadRasterStyle::default(),
            );
            assert!(style.decoration.is_none());
            assert_eq!(style.contour.unwrap().border_color, expected);
        }
    }

    #[test]
    fn four_premultiplied_border_words_follow_the_gradient_and_shadows() {
        let colors = BorderColors {
            left: Color::from_linear(1.0, 0.0, 0.0, 0.5),
            right: Color::from_linear(0.0, 1.0, 0.0, 0.75),
            top: Color::from_linear(0.0, 0.0, 1.0, 1.0),
            bottom: Color::TRANSPARENT,
        };
        let decoration = QuadDecoration::default().with(|decoration| {
            decoration.gradient = Some(Gradient::Linear {
                angle: 0.0,
                stops: [GradientStop {
                    offset: 0.0,
                    color: Color::WHITE,
                }]
                .into_iter()
                .collect(),
                color_space: GradientColorSpace::Linear,
            });
            decoration.shadows = [BoxShadow::default(), BoxShadow::default().with_inset(true)]
                .into_iter()
                .collect();
        });
        let old = words_for(&decoration);
        let words =
            words_for(&decoration.with(|decoration| decoration.border_colors = Some(colors)));
        let mut expected = old;
        assert_eq!(expected[1][2] & PER_SIDE_BORDER_COLOR_FLAG, 0);
        expected[1][2] |= PER_SIDE_BORDER_COLOR_FLAG;
        assert_eq!(expected.len(), 2 + expected[1][3] as usize + 2 * 2);
        expected.extend(
            [
                [0.5_f32, 0.0, 0.0, 0.5],
                [0.0, 0.75, 0.0, 0.75],
                [0.0, 0.0, 1.0, 1.0],
                [0.0; 4],
            ]
            .map(|word| word.map(f32::to_bits)),
        );
        assert_eq!(words, expected);
    }

    #[test]
    fn gradient_payload_uses_zero_words_when_absent_and_three_for_a_single_stop() {
        let mut decoration = QuadDecoration::default()
            .with(|decoration| decoration.background_clip = BackgroundClip::PaddingBox);
        assert_eq!(
            words_for(&decoration),
            [[0; 4], [0, 0, PADDING_BOX_CLIP_FLAG, 0]]
        );
        decoration.gradient = Some(Gradient::Conic {
            center: [0.5; 2],
            start_angle: -std::f32::consts::FRAC_PI_2,
            stops: [GradientStop {
                offset: f32::NAN,
                color: Color::BLACK,
            }]
            .into_iter()
            .collect(),
            color_space: GradientColorSpace::Oklab,
        });
        let words = words_for(&decoration);
        assert_eq!(words.len(), 5);
        assert_eq!(
            words[1][2..],
            [2 << 12 | 1 << 8 | 3 << 6 | PADDING_BOX_CLIP_FLAG, 3]
        );
        assert_eq!(words[2].map(f32::from_bits), [0.5, 0.5, 0.75, 0.0]);
        assert_eq!(words[3].map(f32::from_bits), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(words[4], [0; 4]);
        assert!(words_for(&QuadDecoration::default()).is_empty());
    }

    #[test]
    fn quad_padding_is_the_union_of_all_visible_outer_effects() {
        let mut decoration = QuadDecoration::default().with(|decoration| {
            decoration.ring_offset = 5.0;
            decoration.ring_width = 5.0;
            decoration.ring_color = Color::WHITE;
            decoration.shadows = [
                BoxShadow::new([1.0, -4.0], 2.0, 3.0, Color::WHITE, false),
                BoxShadow::new([-6.0, 1.0], 1.0, -2.0, Color::WHITE, false),
                BoxShadow::default()
                    .with_blur(80.0)
                    .with_color(Color::WHITE)
                    .with_inset(true),
                BoxShadow::default().with_blur(80.0),
            ]
            .into_iter()
            .collect();
        });
        fn pack(decoration: &QuadDecoration) -> PackedQuadStyle<'_> {
            pack_quad_style(
                Color::TRANSPARENT,
                BorderWidths::default(),
                Corners::default(),
                1.0,
                Some((decoration.as_view(), true)),
                QuadRasterStyle::default(),
            )
        }
        let packed = pack(&decoration);
        assert_eq!(packed.effects[3], 13.0);
        let bounds = packed
            .padded_bounds(
                Rect::new(20.0, 30.0, 12.0, 8.0),
                1.5,
                &super::super::IDENTITY,
            )
            .unwrap();
        assert_eq!((bounds.min, bounds.max), ([6.0, 16.0], [46.0, 52.0]));
        decoration.ring_width = 10.0;
        assert_eq!(pack(&decoration).effects[3], 15.0);
    }

    #[test]
    fn ring_snaps_both_edges_and_keeps_positive_width_at_fractional_dpi() {
        let pack = |ring_width, ring_offset, scale: Option<f32>| {
            let decoration = QuadDecoration::default().with(|decoration| {
                decoration.ring_width = ring_width;
                decoration.ring_offset = ring_offset;
                decoration.ring_color = Color::WHITE;
            });
            let style = pack_quad_style(
                Color::TRANSPARENT,
                BorderWidths::default(),
                Corners::default(),
                1.0,
                Some((decoration.as_view(), true)),
                QuadRasterStyle {
                    snap: scale.and_then(|scale| PixelSnap::new(scale, Affine2d::IDENTITY)),
                    ..Default::default()
                },
            );
            let ring = style.has_ring();
            let decoration = style.decoration.unwrap();
            (decoration.ring_width, decoration.ring_offset, ring)
        };
        let scale = 1.5;
        for (width, offset, inner_px, outer_px) in [(1.6, 0.8, 1.0, 4.0), (0.1, 0.2, 0.0, 1.0)] {
            let (width, offset, ring) = pack(width, offset, Some(scale));
            assert!((offset * scale - inner_px).abs() < 1e-6);
            assert!(((offset + width) * scale - outer_px).abs() < 1e-6);
            assert!(ring);
        }
        assert_eq!(pack(1.6, 0.8, None), (1.6, 0.8, true));
    }

    #[test]
    fn oklch_inline_gradient_packs_space_bits_3_with_zero_abi_growth() {
        let decoration = QuadDecoration::default().with(|d| {
            d.gradient = Some(Gradient::Linear {
                angle: 0.0,
                color_space: GradientColorSpace::Oklch,
                stops: [
                    GradientStop {
                        offset: 0.0,
                        color: Color::from_linear(1.0, 0.0, 0.0, 1.0),
                    },
                    GradientStop {
                        offset: 1.0,
                        color: Color::from_linear(0.0, 0.0, 1.0, 1.0),
                    },
                ]
                .into_iter()
                .collect(),
            });
        });
        let words = words_for(&decoration);
        // Same word count as Oklab (2 header + 1 params + 2 stops + 1 offset = 6 words).
        assert_eq!(words.len(), 6);
        assert_eq!((words[1][2] >> 12) & 3, 3);
        let red_lab = fret_render::oklch_gradient_stop([1.0, 0.0, 0.0]);
        let packed_red = words[3].map(f32::from_bits);
        assert_eq!(packed_red, [red_lab[0], red_lab[1], red_lab[2], 1.0]);
    }

    #[test]
    fn procedural_underline_patterns_use_free_effect_bits_without_colliding() {
        for (pattern, expected_id) in [
            (
                QuadPattern::WavyUnderline {
                    wavelength: 6.0,
                    thickness: 1.25,
                },
                1u32,
            ),
            (
                QuadPattern::DottedUnderline {
                    period: 4.0,
                    thickness: 1.5,
                },
                2u32,
            ),
            (
                QuadPattern::DashedUnderline {
                    period: 6.0,
                    thickness: 1.25,
                },
                3u32,
            ),
        ] {
            let style = pack_quad_style(
                Color::TRANSPARENT,
                BorderWidths::default(),
                Corners::all(2.0),
                0.75,
                None,
                QuadRasterStyle {
                    snap: PixelSnap::new(1.5, Affine2d::IDENTITY),
                    projected: false,
                    subpixel_edges: false,
                    indexed_gradient: false,
                    corner_smoothing: 0.6,
                    pattern,
                },
            );
            let flags = style.effects[1].to_bits();
            assert_eq!((flags >> PATTERN_SHIFT) & 3, expected_id);
            assert_eq!(flags & SIMPLE_PRIMITIVE_FLAG, 0);
            assert_ne!(flags & OUTSET_AA_FLAG, 0);
            assert_eq!(flags >> 8, corner_exponent_bits(0.6) >> 8);
            assert_eq!(style.effects[0].to_bits(), pattern.pack_params());
            assert_eq!(style.effects[2], 0.75);
        }
    }
}
