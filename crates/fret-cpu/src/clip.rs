//! Frame-local clip geometry and conservative full-coverage interiors.

use fret_render::{ClipContour, Rect};

use crate::geometry::{PixelRect, Space, axis_aligned};
use crate::pixel::unit;
use crate::quad::{Footprint, MIN_AA, RoundBox, dot, inside_rect, length, normal_width};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ClipGeometry {
    Empty,
    Unbounded,
    AxisRect(Rect, [bool; 2]),
    SoftRect(Rect, [bool; 2], [f32; 2]),
    RoundBox(Rect, RoundBox),
    DualRoundBox([(Rect, RoundBox); 2]),
    // Range in the scene's reusable plane buffer. Both clip chains share it.
    Polygon(usize, usize),
}

impl ClipGeometry {
    pub fn new(contour: ClipContour<'_>, footprint: Footprint, planes: &mut Vec<[f32; 4]>) -> Self {
        if let Some(polygon) = contour.polygon() {
            let start = planes.len();
            planes.extend(
                polygon
                    .planes()
                    .iter()
                    .map(|&[x, y, d]| [x, y, d, normal_width([x, y], footprint)]),
            );
            return Self::Polygon(start, planes.len());
        }
        Self::from_box(contour, footprint)
    }

    pub fn from_box(contour: ClipContour<'_>, footprint: Footprint) -> Self {
        debug_assert!(contour.polygon().is_none());
        if contour.is_empty() {
            return Self::Empty;
        }
        if contour.axes == [false; 2] {
            return Self::Unbounded;
        }
        if contour.radii == [0.0; 4] {
            if contour.hard || axis_aligned(footprint) {
                return Self::AxisRect(contour.bounds, contour.axes);
            }
            let aa =
                std::array::from_fn(|axis| length(footprint.map(|delta| delta[axis])).max(MIN_AA));
            return Self::SoftRect(contour.bounds, contour.axes, aa);
        }
        let shape = RoundBox::from_clip(contour);
        match contour.outer_boundary() {
            Some(outer) => Self::DualRoundBox([
                (contour.bounds, shape),
                (outer.bounds, RoundBox::from_clip(outer)),
            ]),
            None => Self::RoundBox(contour.bounds, shape),
        }
    }

    pub fn coverage(
        &self,
        point: [f32; 2],
        footprint: Footprint,
        planes: &[[f32; 4]],
        crisp: bool,
    ) -> f32 {
        match *self {
            Self::Empty => 0.0,
            Self::Unbounded => 1.0,
            Self::AxisRect(rect, axes) => f32::from(inside_rect(rect, axes, point)),
            Self::SoftRect(rect, axes, aa) => {
                let local = [point[0] - rect.x, point[1] - rect.y];
                let size = [rect.width, rect.height];
                (0..2).filter(|&i| axes[i]).fold(1.0_f32, |coverage, i| {
                    let dist = local[i].min(size[i] - local[i]);
                    let c = if crisp {
                        f32::from(dist >= 0.0)
                    } else {
                        unit(0.5 + dist / aa[i])
                    };
                    coverage.min(c)
                })
            }
            Self::RoundBox(rect, shape) => shape.coverage(rect, point, footprint, crisp),
            Self::DualRoundBox(shapes) => {
                shapes.into_iter().fold(1.0_f32, |coverage, (rect, shape)| {
                    coverage.min(shape.coverage(rect, point, footprint, crisp))
                })
            }
            Self::Polygon(start, end) => {
                let mut coverage = 1.0_f32;
                for &[x, y, offset, aa] in &planes[start..end] {
                    let dist = dot([x, y], point) + offset;
                    let c = if crisp {
                        f32::from(dist <= 0.0)
                    } else {
                        unit(0.5 - dist / aa)
                    };
                    coverage = coverage.min(c);
                    if coverage == 0.0 {
                        break;
                    }
                }
                coverage
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct ResolvedClip {
    geometry: ClipGeometry,
    space: Option<Space>,
    pub parent: Option<usize>,
    pub surface_bounds: Rect,
    pub bounds: PixelRect,
    pub inner_rect: PixelRect,
}

impl ResolvedClip {
    pub fn new(
        contour: ClipContour<'_>,
        geometry: ClipGeometry,
        space: Option<Space>,
        scale: f32,
        snapped: bool,
        scope: (Rect, PixelRect),
        parent: Option<(usize, &Self)>,
    ) -> Self {
        let (surface, pixels) =
            parent.map_or(scope, |(_, clip)| (clip.surface_bounds, clip.bounds));
        let surface_bounds = space
            .filter(|_| !contour.is_empty())
            .and_then(|space| {
                if contour.axes == [false; 2] {
                    return Some(surface);
                }
                let mut bounds = contour.coarse_bounds(space.world);
                if !contour.hard
                    && (contour.polygon().is_some() || contour.radii != [0.0; 4] || !snapped)
                {
                    bounds = bounds.outset(Default::default(), scale.recip());
                }
                surface.intersection(bounds)
            })
            .unwrap_or_default();
        let bounds = PixelRect::cover(surface_bounds, pixels, scale, 0.0);
        let inherited = parent.map_or(bounds, |(_, clip)| bounds.intersection(clip.inner_rect));
        let inner_rect = space.map_or_else(PixelRect::default, |space| {
            interior(contour, geometry, space, inherited, scale)
        });
        Self {
            geometry,
            space,
            parent: parent.map(|(id, _)| id),
            surface_bounds,
            bounds,
            inner_rect,
        }
    }

    pub fn coverage(
        &self,
        pixel: [i64; 2],
        point: [f32; 2],
        planes: &[[f32; 4]],
        crisp: bool,
    ) -> f32 {
        if !self.bounds.contains(pixel[0], pixel[1]) {
            return 0.0;
        }
        self.space.map_or(0.0, |space| {
            self.geometry
                .coverage(space.inverse.point(point), space.derivative, planes, crisp)
        })
    }
}

pub(crate) fn interior(
    contour: ClipContour<'_>,
    geometry: ClipGeometry,
    space: Space,
    mut rect: PixelRect,
    scale: f32,
) -> PixelRect {
    let [a, b, c, d, ..] = space.inverse.to_cols_array();
    if rect.is_empty() || contour.polygon().is_some() || !axis_aligned([[a, b], [c, d]]) {
        return PixelRect::default();
    }
    let safe = if contour.radii == [0.0; 4] {
        contour.bounds
    } else {
        let margin = space
            .derivative
            .into_iter()
            .flatten()
            .fold(MIN_AA, |m, v| m.max(v.abs()));
        let Some(safe) = contour.safe_inner_rect(margin) else {
            return PixelRect::default();
        };
        rect = PixelRect::cover(space.world.bounds(safe), rect, scale, 0.0);
        safe
    };
    if rect.is_empty() {
        return PixelRect::default();
    }
    // Use exactly the inverse mapping and half-open comparisons used by the
    // rasterizer. Each local component depends monotonically on one pixel axis,
    // including reflections and quarter turns. Trim outward-rounded endpoints.
    let inside = |axis: usize, pixel: i64| {
        let mut p = [0.0; 2];
        p[axis] = (pixel as f32 + 0.5) / scale;
        let mut axes = contour.axes;
        axes[if b == 0.0 { 1 - axis } else { axis }] = false;
        inside_rect(safe, axes, space.inverse.point(p))
    };
    for (axis, lo, hi) in [
        (0, &mut rect.x0, &mut rect.x1),
        (1, &mut rect.y0, &mut rect.y1),
    ] {
        // At most one pixel of AA fringe plus one from outward rounding.
        for _ in 0..2 {
            if *lo >= *hi {
                return PixelRect::default();
            }
            if !inside(axis, *lo) {
                *lo += 1;
            }
            if !inside(axis, *hi - 1) {
                *hi -= 1;
            }
        }
        if *lo >= *hi || !inside(axis, *lo) || !inside(axis, *hi - 1) {
            return PixelRect::default();
        }
    }
    // A very large translation can swallow the local AA margin in f32.
    // Confirm the extremal centers against both actual rounded boundaries.
    if contour.radii != [0.0; 4] {
        for x in [rect.x0, rect.x1 - 1] {
            for y in [rect.y0, rect.y1 - 1] {
                let point = [x, y].map(|p| (p as f32 + 0.5) / scale);
                if geometry.coverage(space.inverse.point(point), space.derivative, &[], false)
                    != 1.0
                {
                    return PixelRect::default();
                }
            }
        }
    }
    rect
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::{Affine2d, BorderWidths, ClipBox, ClipPolygon, Corners, SnapMode};

    #[test]
    fn interior_centers_have_full_coverage_through_the_whole_chain() {
        let surface = Rect::new(0.0, 0.0, 80.0, 60.0);
        for scale in [1.0, 1.25, 2.0] {
            let extent = PixelRect::new((80.0 * scale) as usize, (60.0 * scale) as usize);
            for world in [
                Affine2d::IDENTITY,
                Affine2d::from_cols([-1.0, 0.0], [0.0, 1.0], [78.6, 1.2]),
                Affine2d::from_cols([0.0, -1.0], [1.0, 0.0], [2.0, 64.0]),
            ] {
                let space = Space::new(world, scale, SnapMode::Preserve).unwrap();
                let resolve = |shape: ClipBox, parent| {
                    let contour = shape.resolve(None);
                    ResolvedClip::new(
                        contour,
                        ClipGeometry::from_box(contour, space.derivative),
                        Some(space),
                        scale,
                        false,
                        (surface, extent),
                        parent,
                    )
                };
                let parent = resolve(
                    ClipBox::padding_box(
                        Rect::new(7.3, 8.1, 48.5, 40.6),
                        Corners::all(8.0),
                        BorderWidths([1.0, 2.5, 1.25, 0.75]),
                        [true; 2],
                    )
                    .with_corner_smoothing(0.8),
                    None,
                );
                let child = resolve(
                    ClipBox::rect(Rect::new(22.5, 5.1, 40.0, 30.4)),
                    Some((0, &parent)),
                );
                let inner = child.inner_rect;
                assert!(!inner.is_empty());
                assert_eq!(inner.intersection(parent.inner_rect), inner);
                for y in inner.y0..inner.y1 {
                    for x in inner.x0..inner.x1 {
                        let point = [x, y].map(|v| (v as f32 + 0.5) / scale);
                        for clip in [&child, &parent] {
                            assert_eq!(clip.coverage([x, y], point, &[], false), 1.0);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn half_open_edges_exclude_outside_centers_and_complex_clips_never_elide() {
        let extent = PixelRect::new(16, 16);
        let space = Space::new(Affine2d::IDENTITY, 1.0, SnapMode::Preserve).unwrap();
        let contour = ClipBox::rect(Rect::new(1.5, 2.51, 5.0, 6.0)).resolve(None);
        let geometry = ClipGeometry::from_box(contour, space.derivative);
        assert_eq!(
            interior(
                contour,
                geometry,
                space,
                PixelRect::from_edges([[0, 1], [8, 10]]),
                1.0
            ),
            PixelRect::from_edges([[1, 3], [6, 9]])
        );
        let shear = Space::new(
            Affine2d::from_cols([1.0, 0.5], [0.0, 1.0], [0.0; 2]),
            1.0,
            SnapMode::Preserve,
        )
        .unwrap();
        assert!(interior(contour, geometry, shear, extent, 1.0).is_empty());
        let polygon = ClipPolygon::new(&[[0.0, 0.0], [12.0, 0.0], [6.0, 9.0]]).unwrap();
        let geometry = ClipGeometry::new(polygon.contour(), space.derivative, &mut Vec::new());
        assert!(interior(polygon.contour(), geometry, space, extent, 1.0).is_empty());
    }
}
