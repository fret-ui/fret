//! Analytical quad paint matching the shared quad shader geometry.

mod gradient;
mod pattern;
mod sdf;
mod shadow;

use crate::geometry::{PixelRect, Space, axis_aligned};
use crate::pixel::{Pixel, premultiply, scale, src_over, unit};
use crate::span::{Dither, Solid};
use fret_render::{
    BackgroundClip, BorderStyle, BorderWidths, ClipBox, DrawCmd, DrawList, MAX_BOX_SHADOWS,
    PixelSnap, QuadDecorationView, QuadPattern, Rect,
};
pub(crate) use gradient::PreparedGradient;
use pattern::{dash_coverage, underline_pattern_coverage};
pub(crate) use sdf::RoundBox;
use sdf::{Edge, Radii};
use shadow::{PreparedShadow, paint_shadows};

const CLEAR: Pixel = [0.0; 4];
pub(crate) const MIN_AA: f32 = 0.00001;

/// Columns are the local displacements for one physical pixel along X and Y.
pub(crate) type Footprint = [[f32; 2]; 2];

#[derive(Debug)]
pub(crate) struct Quad {
    rect: Rect,
    paint_bounds: Rect,
    fill: Pixel,
    opacity: f32,
    footprint: Footprint,
    style: Option<u32>,
    pub spans: Option<u32>,
}

const _: () = assert!(size_of::<Quad>() <= 96);

#[derive(Debug)]
pub(crate) struct QuadStyle {
    outer: RoundBox,
    padding: PaddingBox,
    padding_fill: bool,
    border: BorderPaint,
    dash_period_min: Option<f32>,
    ring: Option<Ring>,
    gradient: Option<PreparedGradient>,
    border_gradient: Option<PreparedGradient>,
    pattern: QuadPattern,
    shadows: [PreparedShadow; MAX_BOX_SHADOWS],
    shadow_count: usize,
}

#[derive(Debug)]
enum BorderPaint {
    Uniform(Pixel),
    PerSide {
        widths: [f32; 4],
        colors: [Pixel; 4],
    },
}

impl BorderPaint {
    fn sample(&self, [x, y]: [f32; 2], [half_x, half_y]: [f32; 2]) -> Pixel {
        match self {
            Self::Uniform(color) => *color,
            Self::PerSide { widths, colors } => {
                let distances = [x + half_x, half_x - x, y + half_y, half_y - y];
                let t = std::array::from_fn::<_, 4, _>(|side| {
                    let width = widths[side];
                    if width > 0.0 {
                        distances[side] / width.max(1e-6)
                    } else {
                        1e30
                    }
                });
                // Keep the first minimum, as in sdf_quad.wgsl.
                let mut side = 0;
                for candidate in 1..4 {
                    if t[candidate] < t[side] {
                        side = candidate;
                    }
                }
                colors[side]
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum PaddingBox {
    Borderless,
    ParallelInset {
        width: f32,
        shadow_shape: RoundBox,
    },
    Inset {
        shape: RoundBox,
        shift: [f32; 2],
    },
    Empty,
}

#[derive(Debug)]
struct Ring {
    width: f32,
    offset: f32,
    color: Pixel,
}

impl Quad {
    pub(crate) fn new(
        list: &DrawList,
        command: &DrawCmd,
        snap: Option<PixelSnap>,
        pixel_to_local: Footprint,
        ring_visible: impl FnOnce(Rect) -> bool,
        styles: &mut Vec<QuadStyle>,
    ) -> Option<Self> {
        let DrawCmd::SdfQuad {
            mut bounds,
            fill,
            mut border_width,
            paint: paint_id,
            opacity,
        } = *command
        else {
            return None;
        };
        if let Some(snap) = snap {
            bounds = snap.rect(bounds);
            border_width = snap.border(border_width);
        }
        if !valid_rect(bounds)
            || !pixel_to_local
                .iter()
                .flatten()
                .all(|value| value.is_finite())
        {
            return None;
        }
        let mut quad = Self {
            rect: bounds,
            paint_bounds: bounds,
            fill: premultiply(fill),
            opacity: unit(opacity),
            footprint: pixel_to_local,
            style: None,
            spans: None,
        };

        let axis_aligned = axis_aligned(pixel_to_local);
        let widths = border_width.0.map(|width| finite_length(width).max(0.0));
        let has_border = widths != [0.0; 4];
        if paint_id.is_none() && !has_border && axis_aligned {
            return Some(quad);
        }
        let resolved = list.resolve_cmd(command)?;
        let paint = resolved.quad;
        let radii = ClipBox::new(bounds, paint.corners).resolve(None).radii;
        let decoration = resolved.decoration;
        let size = [bounds.width, bounds.height];
        let gradient = match resolved.gradient {
            Some((_, row)) => PreparedGradient::from_payload(row, size),
            None => decoration
                .and_then(|data| data.gradient)
                .and_then(|gradient| PreparedGradient::new(gradient, size)),
        };
        let border_gradient = decoration
            .and_then(|data| data.border_gradient)
            .and_then(|gradient| PreparedGradient::new(gradient, size));
        let ring = decoration
            .and_then(|data| Ring::new(data, snap))
            .filter(|_| ring_visible(bounds));
        let shadows = decoration.map_or(&[][..], |data| {
            &data.shadows[..data.shadows.len().min(MAX_BOX_SHADOWS)]
        });
        let dashed = decoration.is_some_and(|data| data.border_style == BorderStyle::Dashed);
        let padding_fill = (!dashed || border_gradient.is_some())
            && decoration.is_some_and(|data| data.background_clip == BackgroundClip::PaddingBox);
        let pattern = resolved.pattern;
        if axis_aligned
            && !has_border
            && radii == [0.0; 4]
            && !dashed
            && !padding_fill
            && ring.is_none()
            && gradient.is_none()
            && shadows.is_empty()
            && pattern.is_solid()
        {
            return Some(quad);
        }

        let outset = shadows.iter().fold(
            ring.as_ref()
                .map_or(0.0, |ring| (ring.offset + ring.width).max(0.0)),
            |margin, shadow| margin.max(shadow.outer_outset()),
        );
        quad.paint_bounds = bounds.outset(BorderWidths::default(), outset);
        if !valid_rect(quad.paint_bounds) {
            return None;
        }
        let outer_exponent = fret_render::corner_exponent(paint.corner_smoothing);
        let padding = if has_border {
            let contour =
                ClipBox::padding_box(bounds, paint.corners, BorderWidths(widths), [true; 2])
                    .with_corner_smoothing(paint.corner_smoothing)
                    .resolve(None);
            if contour.is_empty() {
                PaddingBox::Empty
            } else if widths == [widths[0]; 4] && outer_exponent > 2.0 {
                // Match sdf_quad.wgsl's parallel SDF offset so uniform superellipse borders
                // keep constant thickness around corners instead of bulging by 2^(1/2 - 1/n).
                PaddingBox::ParallelInset {
                    width: widths[0],
                    shadow_shape: RoundBox::from_clip(contour),
                }
            } else {
                let [left, right, top, bottom] = widths;
                PaddingBox::Inset {
                    shape: RoundBox::from_clip(contour),
                    shift: [0.5 * (right - left), 0.5 * (bottom - top)],
                }
            }
        } else {
            PaddingBox::Borderless
        };
        let dash_period_min = (dashed && has_border).then(|| {
            // Use the widest local pixel step for the dash minimum under an affine transform.
            let pixel = length(pixel_to_local[0]).max(length(pixel_to_local[1]));
            let width = widths.into_iter().fold(0.0, f32::max);
            (6.0 * pixel).max(4.0 * width)
        });
        quad.style = Some(styles.len() as u32);
        let outer = RoundBox {
            half: size.map(|side| 0.5 * side),
            radii: Radii::Circular(radii),
            exponent: outer_exponent,
        };
        let inner = match padding {
            PaddingBox::ParallelInset { shadow_shape, .. } => shadow_shape,
            PaddingBox::Inset { shape, .. } => shape,
            _ => outer,
        };
        styles.push(QuadStyle {
            outer,
            padding,
            padding_fill,
            border: decoration.and_then(|data| data.border_colors).map_or_else(
                || BorderPaint::Uniform(premultiply(paint.border_color)),
                |colors| BorderPaint::PerSide {
                    widths,
                    colors: colors.to_array().map(premultiply),
                },
            ),
            dash_period_min,
            ring,
            gradient,
            border_gradient,
            pattern,
            shadows: std::array::from_fn(|index| {
                shadows
                    .get(index)
                    .map_or_else(PreparedShadow::default, |s| {
                        let shadow = s.resolve(snap);
                        PreparedShadow::new(shadow, if shadow.inset() { inner } else { outer })
                    })
            }),
            shadow_count: shadows.len(),
        });
        Some(quad)
    }

    /// Conservative local paint bounds before the caller's physical-pixel AA margin.
    pub(crate) fn bounds(&self) -> Rect {
        self.paint_bounds
    }

    pub(crate) fn style<'a>(&self, styles: &'a [QuadStyle]) -> Option<&'a QuadStyle> {
        self.style.map(|i| &styles[i as usize])
    }

    pub(crate) fn has_ring(&self, styles: &[QuadStyle]) -> bool {
        self.style(styles).is_some_and(|style| style.ring.is_some())
    }

    pub(crate) fn aa_padding(&self) -> f32 {
        if self.style.is_some() { 1.5 } else { 0.0 }
    }

    pub(crate) fn paint_clipped(
        &self,
        style: Option<&QuadStyle>,
        point: [f32; 2],
        clip: f32,
        ring_clip: f32,
        crisp: bool,
    ) -> Pixel {
        let Some(style) = style else {
            if clip > 0.0 && inside_rect(self.rect, [true; 2], point) {
                return scale(self.fill, clip * self.opacity);
            }
            return CLEAR;
        };
        if self.opacity == 0.0 || (clip <= 0.0 && style.ring.is_none()) {
            return CLEAR;
        }
        let point = centered(point, self.rect, style.outer.half);
        let color = style.paint(point, self.footprint, self.fill, clip, ring_clip, crisp);
        scale(color, self.opacity)
    }
}

impl QuadStyle {
    fn solid_card(&self) -> bool {
        self.ring.is_none()
            && self.gradient.is_none()
            && self.border_gradient.is_none()
            && self.pattern.is_solid()
            && self.dash_period_min.is_none()
    }

    fn paint(
        &self,
        point: [f32; 2],
        footprint: Footprint,
        fill: Pixel,
        clip: f32,
        ring_clip: f32,
        crisp: bool,
    ) -> Pixel {
        if !self.pattern.is_solid() {
            if clip <= 0.0 {
                return CLEAR;
            }
            let size = self.outer.half.map(|half| 2.0 * half);
            let fill = self
                .gradient
                .as_ref()
                .map_or(fill, |gradient| gradient.sample(point, size));
            let pattern_cov =
                underline_pattern_coverage(self.pattern, point, size, footprint, crisp);
            return scale(fill, pattern_cov * clip);
        }
        let edge = self.outer.edge(point, footprint);
        let mut ring = CLEAR;
        let mut edges = [0.0; 2];
        let mut ring_alpha = 0.0;
        if let Some(style) = &self.ring
            && ring_clip > 0.0
        {
            edges = [style.offset, style.offset + style.width]
                .map(|offset| ring_coverage(edge.coverage(offset, crisp)));
            ring_alpha = style.color[3] * ring_clip;
            ring = scale(style.color, (edges[1] - edges[0]) * ring_clip);
        }
        let ring_overlap =
            |coverage: f32| (edges[1].min(coverage) - edges[0].min(coverage)) * ring_alpha;
        if clip <= 0.0 {
            return ring;
        }
        let coverage = if self.ring.is_some() {
            ring_coverage(edge.coverage(0.0, crisp))
        } else {
            edge.coverage(0.0, crisp)
        };
        let mut color = if coverage > 0.0 {
            self.paint_box(
                (point, footprint),
                fill,
                (edge, coverage, crisp),
                ring_overlap,
            )
        } else {
            CLEAR
        };
        let shadow_weight = (1.0 - color[3] - ring[3]).max(0.0);
        if shadow_weight > 0.0 && self.shadow_count > 0 {
            let outer = paint_shadows(
                &self.shadows[..self.shadow_count],
                point,
                footprint,
                None,
                crisp,
            );
            color = std::array::from_fn(|i| color[i] + outer[i] * shadow_weight);
        }
        std::array::from_fn(|i| ring[i] + color[i] * clip)
    }

    fn paint_box(
        &self,
        (point, footprint): ([f32; 2], Footprint),
        fill: Pixel,
        (edge, coverage, crisp): (Edge, f32, bool),
        ring_overlap: impl Fn(f32) -> f32,
    ) -> Pixel {
        let fill = self.gradient.as_ref().map_or(fill, |gradient| {
            gradient.sample(point, self.outer.half.map(|half| 2.0 * half))
        });
        let (inner_point, inner_coverage) = match self.padding {
            PaddingBox::Borderless => (point, coverage),
            PaddingBox::ParallelInset { width, .. } => {
                let weight = edge.coverage(-width, crisp);
                let weight = if self.ring.is_some() {
                    ring_coverage(weight)
                } else {
                    weight
                };
                (point, weight.min(coverage))
            }
            PaddingBox::Inset { shape, shift } => {
                let point = [point[0] + shift[0], point[1] + shift[1]];
                let weight = shape.edge(point, footprint).coverage(0.0, crisp);
                let weight = if self.ring.is_some() {
                    ring_coverage(weight)
                } else {
                    weight
                };
                let weight = weight.min(coverage);
                (point, weight)
            }
            PaddingBox::Empty => (point, 0.0),
        };
        let inset = if inner_coverage > 0.0 && self.shadow_count > 0 {
            paint_shadows(
                &self.shadows[..self.shadow_count],
                inner_point,
                footprint,
                Some(inner_coverage),
                crisp,
            )
        } else {
            CLEAR
        };
        // Split the rounded contour into disjoint samples. Remove covered samples from
        // each band before placing the ring on top to preserve alpha at shared AA edges.
        let inner_weight = inner_coverage - ring_overlap(inner_coverage);
        let inner_fill = scale(src_over(inset, fill), inner_weight);
        let band = (coverage - ring_overlap(coverage) - inner_weight).max(0.0);
        if band == 0.0 {
            return inner_fill;
        }
        let border = self.border_gradient.as_ref().map_or_else(
            || self.border.sample(point, self.outer.half),
            |gradient| gradient.sample(point, self.outer.half.map(|half| 2.0 * half)),
        );
        let border_coverage = self.dash_period_min.map_or(band, |period_min| {
            band * dash_coverage(point, self.outer, period_min, edge.aa, crisp)
        });
        if self.padding_fill {
            return std::array::from_fn(|i| inner_fill[i] + border[i] * border_coverage);
        }
        let border_fill = src_over(border, fill);
        std::array::from_fn(|i| {
            inner_fill[i] + border_fill[i] * border_coverage + fill[i] * (band - border_coverage)
        })
    }
}

// A ten-bit coverage lattice is exactly representable in the GPU's half-float
// isolation attachment, including the complementary coverage of the box.
fn ring_coverage(coverage: f32) -> f32 {
    (coverage * 1024.0 + 0.5).floor() / 1024.0
}

impl Ring {
    fn new(data: QuadDecorationView<'_>, snap: Option<PixelSnap>) -> Option<Self> {
        let (width, offset) = data.ring_geometry(snap);
        let color = premultiply(data.ring_color);
        if width == 0.0 || color[3] <= 0.0 {
            return None;
        }
        Some(Self {
            width,
            offset,
            color,
        })
    }
}

#[inline]
pub(crate) fn inside_rect(rect: Rect, [clip_x, clip_y]: [bool; 2], [x, y]: [f32; 2]) -> bool {
    (!clip_x || (x >= rect.x && x < rect.x + rect.width))
        && (!clip_y || (y >= rect.y && y < rect.y + rect.height))
}

fn valid_rect(rect: Rect) -> bool {
    rect.width > 0.0
        && rect.height > 0.0
        && rect.x.is_finite()
        && rect.y.is_finite()
        && (rect.x + rect.width).is_finite()
        && (rect.y + rect.height).is_finite()
}

fn centered([x, y]: [f32; 2], rect: Rect, [hw, hh]: [f32; 2]) -> [f32; 2] {
    [x - rect.x - hw, y - rect.y - hh]
}

pub(crate) fn dot([x, y]: [f32; 2], [u, v]: [f32; 2]) -> f32 {
    x * u + y * v
}

pub(crate) fn length([x, y]: [f32; 2]) -> f32 {
    let length = (x * x + y * y).sqrt();
    if length.is_finite() && (length > 0.0 || (x == 0.0 && y == 0.0)) {
        length
    } else {
        x.hypot(y)
    }
}

pub(crate) fn normal_width(normal: [f32; 2], footprint: Footprint) -> f32 {
    length(footprint.map(|step| dot(normal, step))).max(MIN_AA)
}

fn finite_length(value: f32) -> f32 {
    if (12.0 * value).is_finite() {
        value
    } else {
        0.0
    }
}

/// The core excludes both corner axes. In the adjacent strips only one
/// axis can intersect a corner, so the flat fill reaches the padding edge.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Spans {
    SolidAxisRect {
        rect: PixelRect,
        fill: Solid,
    },
    RoundedSolidCard {
        core: PixelRect,
        body: PixelRect,
        fill: Solid,
        flat: [i64; 2],
    },
}

impl Quad {
    pub(crate) fn prepare_spans(
        &self,
        styles: &[QuadStyle],
        space: Space,
        scale_factor: f32,
        pixels: PixelRect,
        dither: Dither,
    ) -> Option<Spans> {
        let [a, b, c, d, ..] = space.inverse.to_cols_array();
        if !axis_aligned([[a, b], [c, d]]) {
            return None;
        }
        let fill = Solid::new(scale(self.fill, self.opacity), dither);
        let Some(style) = self.style(styles) else {
            let contour = ClipBox::rect(self.rect).resolve(None);
            let rect = crate::clip::interior(
                contour,
                crate::clip::ClipGeometry::AxisRect(self.rect, [true; 2]),
                space,
                pixels,
                scale_factor,
            );
            return (!rect.is_empty()).then_some(Spans::SolidAxisRect { rect, fill });
        };
        let shadows = &style.shadows[..style.shadow_count];
        if (!shadows.is_empty() && (style.padding_fill || shadows.iter().any(|s| s.inset)))
            || !style.solid_card()
        {
            return None;
        }
        let (inner, shift) = match style.padding {
            PaddingBox::Empty => return None,
            PaddingBox::Borderless => (style.outer, [0.0; 2]),
            PaddingBox::ParallelInset { shadow_shape, .. } => (shadow_shape, [0.0; 2]),
            PaddingBox::Inset { shape, shift } => (shape, shift),
        };
        let aa = self
            .footprint
            .into_iter()
            .flatten()
            .fold(MIN_AA, |m, n| m.max(n.abs()));
        let outer = style.outer;
        // Keep the margin representable through the centering and inset
        // subtractions. Extreme dimensions fall back to analytical coverage.
        if outer
            .half
            .into_iter()
            .any(|v| v * (8.0 * f32::EPSILON) >= aa)
        {
            return None;
        }
        let (outer_radius, outer_uniform) = outer.radius_bounds();
        let (inner_radius, inner_uniform) = inner.radius_bounds();
        // Test actual inverse-mapped centers, including the rounded subtraction
        // and asymmetric shift used by the two SDF evaluations. Each predicate
        // is monotone on its own axis even for reflections and quarter turns.
        let inset = |corners: bool| {
            let mut rect = pixels;
            for (axis, lo, hi) in [
                (0, &mut rect.x0, &mut rect.x1),
                (1, &mut rect.y0, &mut rect.y1),
            ] {
                let local = if b == 0.0 { axis } else { 1 - axis };
                let delta = self.footprint[axis][local];
                if !delta.is_normal() {
                    return PixelRect::default();
                }
                let origin = [self.rect.x, self.rect.y][local];
                let margin = |r: f32| if corners { r + 2.0 * aa } else { aa };
                let outer_limit = outer.half[local] - margin(outer_radius);
                let inner_limit = inner.half[local] - margin(inner_radius);
                if outer_limit < 0.0 || inner_limit < 0.0 {
                    // Short cards may still have long horizontal fill spans.
                    *hi = *lo;
                    continue;
                }
                let outside = |p: i64, sign: f32| {
                    let mut point = [0.0; 2];
                    point[axis] = (p as f32 + 0.5) / scale_factor;
                    let v = space.inverse.point(point)[local] - origin - outer.half[local];
                    v * sign > outer_limit || (v + shift[local]) * sign > inner_limit
                };
                let sign = delta.signum();
                *lo = partition(*lo, *hi, |p| outside(p, -sign));
                *hi = partition(*lo, *hi, |p| !outside(p, sign));
            }
            rect
        };
        let core = inset(true);
        if core.x0 >= core.x1 {
            return None;
        }
        let mut flat = [core.x0, core.x1];
        if !outer_uniform || !inner_uniform || !matches!(style.border, BorderPaint::Uniform(_)) {
            flat[1] = flat[0];
        } else if !shadows.is_empty() {
            let axis = usize::from(b != 0.0);
            let limit = shadow::plateau(shadows, axis);
            let sign = self.footprint[0][axis].signum();
            let origin = [self.rect.x, self.rect.y][axis];
            let position = |x| {
                let point = space.inverse.point([(x as f32 + 0.5) / scale_factor, 0.0]);
                (point[axis] - origin - outer.half[axis]) * sign
            };
            flat[0] = partition(core.x0, core.x1, |x| position(x) <= -limit);
            flat[1] = partition(flat[0], core.x1, |x| position(x) < limit);
        }
        // A translucent interior still sees the outer shadow. Only the
        // common plateau may reuse a single fully composited sample.
        let (core, body) = if !shadows.is_empty() && fill.color[3] < 1.0 {
            if flat[0] >= flat[1] {
                return None;
            }
            (PixelRect::default(), PixelRect::default())
        } else {
            (core, inset(false))
        };
        Some(Spans::RoundedSolidCard {
            core,
            body,
            fill,
            flat,
        })
    }
}

/// Specialized edge shader for unclipped, axis-aligned circular cards.
/// A shadowed card can use this even when too short for a solid span.
pub(crate) struct CardEdge<'a> {
    quad: &'a Quad,
    shadows: &'a [PreparedShadow],
    body_limit: [f32; 2],
    outer: ([f32; 2], [f32; 4]),
    inner: Option<([f32; 2], [f32; 4])>,
    border: Pixel,
    fill_solid: Solid,
    border_solid: Solid,
}

impl Quad {
    pub(crate) fn card_edge<'a>(
        &'a self,
        style: Option<&'a QuadStyle>,
        dither: Dither,
    ) -> Option<CardEdge<'a>> {
        let style = style?;
        let shadows = &style.shadows[..style.shadow_count];
        if (self.spans.is_none() && shadows.is_empty())
            || !axis_aligned(self.footprint)
            || !style.solid_card()
            || style.padding_fill
            || style.outer.exponent != 2.0
            || !shadows.iter().all(PreparedShadow::blurred_outer)
        {
            return None;
        }
        let Radii::Circular(radii) = style.outer.radii else {
            return None;
        };
        let BorderPaint::Uniform(border) = style.border else {
            return None;
        };
        let inner = match style.padding {
            PaddingBox::Borderless => None,
            PaddingBox::Inset { shape, shift } if shift == [0.0; 2] => {
                let Radii::Circular(radii) = shape.radii else {
                    return None;
                };
                Some((shape.half, radii))
            }
            _ => return None,
        };
        let border = src_over(border, self.fill);
        let aa = self
            .footprint
            .into_iter()
            .flatten()
            .fold(MIN_AA, |m, n| m.max(n.abs()));
        // A subsequent shadow can expose sub-code differences on an opaque
        // edge. Match the generic painter even in final-output dither mode.
        let dither = if !shadows.is_empty() && dither == Dither::Output {
            Dither::Blended
        } else {
            dither
        };
        Some(CardEdge {
            quad: self,
            shadows,
            body_limit: style.outer.half.map(|v| v + aa),
            outer: (style.outer.half, radii),
            inner,
            border,
            fill_solid: Solid::new(scale(self.fill, self.opacity), dither),
            border_solid: Solid::new(scale(border, self.opacity), dither),
        })
    }
}
impl CardEdge<'_> {
    #[inline]
    pub(crate) fn paint(&self, point: [f32; 2], crisp: bool) -> (Pixel, bool) {
        let q = self.quad;
        let p = centered(point, q.rect, self.outer.0);
        let mut color = CLEAR;
        if p[0].abs() <= self.body_limit[0] && p[1].abs() <= self.body_limit[1] {
            let coverage = |(half, radii)| {
                sdf::round_edge(p, half, radii, 2.0, q.footprint).coverage(0.0, crisp)
            };
            let outer = coverage(self.outer);
            if outer > 0.0 {
                let inner = self.inner.map_or(outer, |shape| coverage(shape).min(outer));
                if inner == 1.0 && (q.fill[3] == 1.0 || self.shadows.is_empty()) {
                    return (self.fill_solid.color, self.fill_solid.amp != [0.0; 3]);
                }
                let band = outer - inner;
                if band == 1.0 && inner == 0.0 && (self.border[3] == 1.0 || self.shadows.is_empty())
                {
                    return (self.border_solid.color, self.border_solid.amp != [0.0; 3]);
                }
                color = std::array::from_fn(|i| q.fill[i] * inner + self.border[i] * band);
            }
        }
        if color[3] < 1.0 && !self.shadows.is_empty() {
            let shadow = paint_shadows(self.shadows, p, q.footprint, None, crisp);
            color = src_over(color, shadow);
        }
        // Pure black shadows have no dither headroom in any channel.
        let dither = color[0] != 0.0 || color[1] != 0.0 || color[2] != 0.0;
        (scale(color, q.opacity), dither)
    }
}

fn partition(mut lo: i64, mut hi: i64, mut before: impl FnMut(i64) -> bool) -> i64 {
    while lo < hi {
        let mid = lo + ((hi.abs_diff(lo) / 2) as i64);
        if before(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

#[cfg(test)]
mod tests;
