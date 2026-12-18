//! Edge-colored signed distances for filled glyph outlines.

use std::ops::{Add, Mul, Sub};

use zeno::{Transform, Verb};

use super::{RasterContent, RasterImage, RasterPlacement, outline::OutlinePath};

const MAX_SEGMENTS: usize = 1024;
const MAX_CONTOURS: usize = 128;
// Bounds the padded area times edge count, charging extra for quadratic solves.
const MAX_SAMPLE_WORK: usize = 1 << 20;
const MAX_CUBIC_ERROR: f64 = 0.125;
// Bound both the pen's retained path and skrifa's outline drawing scratch.
pub(super) const MAX_PATH_WORK: usize = 4 * MAX_SEGMENTS + 2 * MAX_CONTOURS;
pub(super) const MAX_DRAW_MEMORY: usize = 128 * 1024;

const RED: u8 = 1;
const GREEN: u8 = 2;
const BLUE: u8 = 4;
const CHANNELS: [u8; 3] = [RED, GREEN, BLUE];
const MAGENTA: u8 = RED | BLUE;
const CYAN: u8 = GREEN | BLUE;
const YELLOW: u8 = RED | GREEN;
const WHITE: u8 = RED | GREEN | BLUE;

#[derive(Clone, Copy, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

impl Point {
    const ZERO: Self = Self { x: 0.0, y: 0.0 };

    fn dot(self, rhs: Self) -> f64 {
        self.x * rhs.x + self.y * rhs.y
    }

    fn cross(self, rhs: Self) -> f64 {
        self.x * rhs.y - self.y * rhs.x
    }

    fn unit_or(self, fallback: Self) -> Self {
        let length = self.dot(self).sqrt();
        if length > 0.0 {
            self * length.recip()
        } else {
            fallback
        }
    }

    fn lerp(self, rhs: Self, t: f64) -> Self {
        self + (rhs - self) * t
    }
}

impl Add for Point {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
        }
    }
}

impl Sub for Point {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
        }
    }
}

impl Mul<f64> for Point {
    type Output = Self;

    fn mul(self, factor: f64) -> Self {
        Self {
            x: self.x * factor,
            y: self.y * factor,
        }
    }
}

#[derive(Clone, Copy)]
enum Curve {
    Line(Point, Point),
    Quad(Point, Point, Point),
}

impl Curve {
    fn halves(self) -> [Self; 2] {
        match self {
            Self::Line(a, b) => {
                let mid = a.lerp(b, 0.5);
                [Self::Line(a, mid), Self::Line(mid, b)]
            }
            Self::Quad(a, b, c) => {
                let ab = a.lerp(b, 0.5);
                let bc = b.lerp(c, 0.5);
                let mid = ab.lerp(bc, 0.5);
                [Self::Quad(a, ab, mid), Self::Quad(mid, bc, c)]
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Edge {
    curve: Curve,
    start: Point,
    end: Point,
    // Power basis relative to start, p(t) = start + (linear + bend * t) * t.
    linear: Point,
    bend: Point,
    directions: [Point; 2],
    hull_min: Point,
    hull_max: Point,
    color: u8,
}

impl Edge {
    fn new(curve: Curve) -> Option<Self> {
        let (start, control, end) = match curve {
            Curve::Line(a, b) => (a, a.lerp(b, 0.5), b),
            Curve::Quad(a, b, c) => (a, b, c),
        };
        if start == control && start == end {
            return None;
        }
        let first = control - start;
        let last = end - control;
        let first_unit = first.unit_or(Point::ZERO);
        let last_unit = last.unit_or(first_unit);
        let directions = [
            if first_unit == Point::ZERO {
                last_unit
            } else {
                first_unit
            },
            last_unit,
        ];
        let (linear, bend) = match curve {
            Curve::Line(..) => (end - start, Point::ZERO),
            Curve::Quad(..) => (first * 2.0, last - first),
        };
        Some(Self {
            curve,
            start,
            end,
            linear,
            bend,
            directions,
            hull_min: Point {
                x: start.x.min(control.x).min(end.x),
                y: start.y.min(control.y).min(end.y),
            },
            hull_max: Point {
                x: start.x.max(control.x).max(end.x),
                y: start.y.max(control.y).max(end.y),
            },
            color: WHITE,
        })
    }

    fn starts_corner(&self, prior: &Self) -> bool {
        let [next, _] = self.directions;
        let [_, previous] = prior.directions;
        // sin(3 radians), the Chlumský edge-coloring threshold.
        previous.cross(next).abs() > 0.141_120_008_059_867_2 || previous.dot(next) <= 0.0
    }

    fn area_twice(&self, origin: Point) -> f64 {
        (self.start - origin).cross(self.end - origin) + self.linear.cross(self.bend) / 3.0
    }

    fn point_at(&self, t: f64) -> Point {
        self.start + (self.linear + self.bend * t) * t
    }

    fn lower_bound_squared(&self, point: Point) -> f64 {
        let dx = (self.hull_min.x - point.x)
            .max(point.x - self.hull_max.x)
            .max(0.0);
        let dy = (self.hull_min.y - point.y)
            .max(point.y - self.hull_max.y)
            .max(0.0);
        dx * dx + dy * dy
    }

    fn nearest(&self, point: Point) -> Distance {
        let delta = point - self.start;
        let speed_squared = self.linear.dot(self.linear);
        if self.bend == Point::ZERO {
            let t = delta.dot(self.linear) / speed_squared;
            return if t <= 0.0 {
                Distance::at_endpoint(delta, self.directions[0], -1.0)
            } else if t >= 1.0 {
                Distance::at_endpoint(point - self.end, self.directions[1], 1.0)
            } else {
                Distance::perpendicular(self.directions[0].cross(delta))
            };
        }

        let mut nearest = Distance::at_endpoint(delta, self.directions[0], -1.0);
        nearest.take_closer(Distance::at_endpoint(
            point - self.end,
            self.directions[1],
            1.0,
        ));
        // Stationary points of the squared Euclidean distance to the quadratic.
        let [a, b, c, d] = [
            2.0 * self.bend.dot(self.bend),
            3.0 * self.bend.dot(self.linear),
            speed_squared - 2.0 * self.bend.dot(delta),
            -self.linear.dot(delta),
        ];
        let polynomial = |t| ((a * t + b) * t + c) * t + d;
        let mut stops = quadratic_roots(3.0 * a, 2.0 * b, c)
            .map(|t| if (0.0..1.0).contains(&t) { t } else { 1.0 });
        if stops[0] > stops[1] {
            stops.swap(0, 1);
        }
        let mut low = 0.0;
        for high in [stops[0], stops[1], 1.0] {
            // Only negative-to-positive crossings can minimize the squared distance.
            if high > low && polynomial(low) < 0.0 && polynomial(high) >= 0.0 {
                let t = if polynomial(high) == 0.0 {
                    high
                } else {
                    bisect(low, high, |t| polynomial(t) < 0.0)
                };
                if t < 1.0 {
                    let to_point = delta - (self.linear + self.bend * t) * t;
                    let tangent = (self.linear + self.bend * (2.0 * t)).unit_or(self.directions[0]);
                    nearest.take_closer(Distance {
                        squared: to_point.dot(to_point),
                        perpendicular: tangent.cross(to_point),
                        extend: false,
                    });
                }
            }
            low = high;
        }
        nearest
    }

    fn crossings(&self, y: f64, crossings: &mut Vec<(f64, i32)>) {
        if y < self.hull_min.y || y >= self.hull_max.y {
            return;
        }
        if self.bend == Point::ZERO {
            if let Some(winding) = crossing_direction(self.start.y, self.end.y, y) {
                let t = (y - self.start.y) / self.linear.y;
                crossings.push((self.point_at(t).x, winding));
            }
            return;
        }
        // Split the ray test at the Y extremum so each interval has at most one crossing.
        let mut span = |low, high, start_y, end_y| {
            if let Some(winding) = crossing_direction(start_y, end_y, y) {
                let t = if y == start_y {
                    low
                } else if y == end_y {
                    high
                } else {
                    bisect(low, high, |t| (self.point_at(t).y < y) == (winding > 0))
                };
                crossings.push((self.point_at(t).x, winding));
            }
        };
        let extremum = -self.linear.y / (2.0 * self.bend.y);
        if extremum > 0.0 && extremum < 1.0 {
            let turn_y = self.point_at(extremum).y;
            span(0.0, extremum, self.start.y, turn_y);
            span(extremum, 1.0, turn_y, self.end.y);
        } else {
            span(0.0, 1.0, self.start.y, self.end.y);
        }
    }
}

fn quadratic_roots(a: f64, b: f64, c: f64) -> [f64; 2] {
    if a == 0.0 {
        return [-c / b, f64::NAN];
    }
    let root = (b * b - 4.0 * a * c).sqrt();
    let q = -0.5 * (b + root.copysign(b));
    [q / a, c / q]
}

fn bisect(mut low: f64, mut high: f64, before_root: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..28 {
        let mid = low.midpoint(high);
        if before_root(mid) {
            low = mid;
        } else {
            high = mid;
        }
    }
    low.midpoint(high)
}

fn crossing_direction(start_y: f64, end_y: f64, y: f64) -> Option<i32> {
    if start_y <= y && y < end_y {
        Some(1)
    } else if end_y <= y && y < start_y {
        Some(-1)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct Distance {
    squared: f64,
    perpendicular: f64,
    extend: bool,
}

impl Distance {
    const FAR: Self = Self {
        squared: f64::INFINITY,
        perpendicular: 0.0,
        extend: false,
    };

    fn perpendicular(distance: f64) -> Self {
        Self {
            squared: distance * distance,
            perpendicular: distance,
            extend: false,
        }
    }

    fn at_endpoint(delta: Point, direction: Point, outward: f64) -> Self {
        Self {
            squared: delta.dot(delta),
            perpendicular: direction.cross(delta),
            extend: direction.dot(delta) * outward > 0.0,
        }
    }

    fn take_closer(&mut self, candidate: Self) {
        // At equal radius, the larger cross product with the unit tangent is
        // also the larger |cross(tangent, unit-to-sample)|.
        let difference = candidate.squared - self.squared;
        if difference < -1e-12
            || (difference.abs() <= 1e-12
                && candidate.perpendicular.abs() > self.perpendicular.abs())
        {
            *self = candidate;
        }
    }

    fn pseudo_signed(self) -> f64 {
        if self.extend {
            self.perpendicular
        } else {
            self.squared.sqrt().copysign(self.perpendicular)
        }
    }
}

#[derive(Default)]
pub(super) struct Rasterizer {
    edges: Vec<Edge>,
    crossings: Vec<(f64, i32)>,
}

impl Rasterizer {
    pub(super) fn render(
        &mut self,
        path: &OutlinePath,
        transform: Transform,
        spread: u32,
        max_extent: u32,
        image: &mut RasterImage,
    ) -> Option<()> {
        let bounds = path.bounds(transform)?;
        if bounds.width() <= 0.0 || bounds.height() <= 0.0 || spread == 0 {
            return None;
        }
        let padding = i32::try_from(spread).ok()?;
        // Match Zeno's bottom-left mask placement, including the pen offset.
        let width = (bounds.max.x.ceil() - bounds.min.x.floor()) as u32;
        let height = (bounds.max.y.ceil() - bounds.min.y.floor()) as u32;
        let width = width.checked_add(2 * spread)?;
        let height = height.checked_add(2 * spread)?;
        if width.max(height) > max_extent {
            return None;
        }
        let left = (bounds.min.x.floor() as i32).checked_sub(padding)?;
        let top = (bounds.max.y.ceil() as i32).checked_add(padding)?;
        self.build_edges(path, transform)?;
        let texels = (width as usize).checked_mul(height as usize)?;
        let edge_work: usize = self
            .edges
            .iter()
            .map(|edge| match edge.curve {
                Curve::Line(..) => 1,
                Curve::Quad(..) => 3,
            })
            .sum();
        if texels > MAX_SAMPLE_WORK / edge_work {
            return None;
        }

        let encode = |distance: f64| {
            (128.0_f64 + distance * (127.0 / f64::from(spread)))
                .clamp(0.0, 255.0)
                .round() as u8
        };
        image.data.resize(texels * 4, 0);
        let mut has_ink = false;
        for (row, bytes) in image.data.chunks_exact_mut(width as usize * 4).enumerate() {
            // Skrifa's Y axis is up, while image rows start at the top.
            let y = f64::from(top) - row as f64 - 0.5;
            self.crossings.clear();
            for edge in &self.edges {
                edge.crossings(y, &mut self.crossings);
            }
            self.crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut crossings = self.crossings.iter().peekable();
            let mut winding = 0;
            for (column, pixel) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = f64::from(left) + column as f64 + 0.5;
                while let Some(&&(cross_x, change)) = crossings.peek() {
                    if cross_x > x {
                        break;
                    }
                    winding += change;
                    crossings.next();
                }
                let inside = winding != 0;
                has_ink |= inside;
                *pixel = sample(&self.edges, Point { x, y }, inside).map(encode);
            }
        }
        if !has_ink {
            image.clear();
            return None;
        }
        image.content = RasterContent::Color;
        image.placement = RasterPlacement {
            left,
            top,
            width,
            height,
        };
        Some(())
    }

    fn build_edges(&mut self, path: &OutlinePath, transform: Transform) -> Option<()> {
        self.edges.clear();
        let (points, verbs) = path.data();
        if path.work() > MAX_PATH_WORK {
            return None;
        }
        let mut points = points.iter().map(|&point| {
            let point = transform.transform_point(point);
            Point {
                x: f64::from(point.x),
                y: f64::from(point.y),
            }
        });
        let mut contour = None;
        let mut count = 0;
        for verb in verbs {
            if *verb == Verb::MoveTo {
                count += 1;
                if count > MAX_CONTOURS || contour.is_some() {
                    return None;
                }
                let start = points.next()?;
                contour = Some((start, start, self.edges.len()));
                continue;
            }
            let (start, current, first) = contour.as_mut()?;
            let end = match verb {
                Verb::LineTo => {
                    let end = points.next()?;
                    self.push(Curve::Line(*current, end))?;
                    end
                }
                Verb::QuadTo => {
                    let control = points.next()?;
                    let end = points.next()?;
                    self.push(Curve::Quad(*current, control, end))?;
                    end
                }
                Verb::CurveTo => {
                    let b = points.next()?;
                    let c = points.next()?;
                    let end = points.next()?;
                    self.push_cubic(*current, b, c, end)?;
                    end
                }
                Verb::Close => {
                    self.push(Curve::Line(*current, *start))?;
                    self.color_contour(*first, *start)?;
                    contour = None;
                    continue;
                }
                Verb::MoveTo => unreachable!(),
            };
            *current = end;
        }
        (contour.is_none() && !self.edges.is_empty()).then_some(())
    }

    fn push(&mut self, curve: Curve) -> Option<()> {
        if let Some(edge) = Edge::new(curve) {
            if self.edges.len() == MAX_SEGMENTS {
                return None;
            }
            self.edges.push(edge);
        }
        Some(())
    }

    fn push_cubic(&mut self, a: Point, b: Point, c: Point, d: Point) -> Option<()> {
        // Matching endpoints and midpoint leaves the cubic term times
        // t*(t-0.5)*(t-1). Its maximum magnitude is sqrt(3)/36 on [0,1].
        let cubic = (d - c) - (c - b) * 2.0 + (b - a);
        let error = cubic.dot(cubic).sqrt() * (3.0_f64.sqrt() / 36.0);
        let pieces = (2_u32..=4).find(|&n| error <= MAX_CUBIC_ERROR * f64::from(n.pow(3)))?;
        let at = |t| {
            a.lerp(b, t)
                .lerp(b.lerp(c, t), t)
                .lerp(b.lerp(c, t).lerp(c.lerp(d, t), t), t)
        };
        let mut start = a;
        for piece in 1..=pieces {
            let end = if piece == pieces {
                d
            } else {
                at(f64::from(piece) / f64::from(pieces))
            };
            let mid = at((f64::from(piece) - 0.5) / f64::from(pieces));
            self.push(Curve::Quad(start, mid * 2.0 - (start + end) * 0.5, end))?;
            start = end;
        }
        Some(())
    }

    fn color_contour(&mut self, first: usize, origin: Point) -> Option<()> {
        let edges = &self.edges[first..];
        let area = edges
            .iter()
            .map(|edge| edge.area_twice(origin))
            .sum::<f64>();
        if edges.len() < 2 || area.abs() <= f64::EPSILON {
            self.edges.truncate(first);
            return Some(());
        }
        let mut corners = (0..edges.len()).filter(|&index| {
            edges[index].starts_corner(&edges[(index + edges.len() - 1) % edges.len()])
        });
        let Some(mut start) = corners.next() else {
            return Some(());
        };
        let sharp = 1 + corners.count();
        if sharp == 1 {
            if edges.len() == 2 {
                if self.edges.len() == MAX_SEGMENTS {
                    return None;
                }
                let [a, b] = self.edges[first].curve.halves();
                self.edges[first] = Edge::new(a)?;
                self.edges.insert(first + 1, Edge::new(b)?);
                start *= 2;
            }
            let edges = &mut self.edges[first..];
            let count = edges.len();
            for step in 0..count {
                edges[(start + step) % count].color = [MAGENTA, WHITE, CYAN][step * 3 / count];
            }
        } else {
            let edges = &mut self.edges[first..];
            let count = edges.len();
            let mut wedge = 0_usize;
            for step in 0..count {
                let index = (start + step) % count;
                if step != 0 && edges[index].starts_corner(&edges[(index + count - 1) % count]) {
                    wedge += 1;
                }
                // Close the color cycle with two distinct masks at the starting corner.
                let color = if wedge + 1 == sharp && wedge.is_multiple_of(3) {
                    CYAN
                } else {
                    [MAGENTA, CYAN, YELLOW][wedge % 3]
                };
                edges[index].color = color;
            }
        }
        Some(())
    }
}

fn sample(edges: &[Edge], point: Point, inside: bool) -> [f64; 4] {
    let mut nearest = [Distance::FAR; 3];
    for edge in edges {
        if matches!(edge.curve, Curve::Quad(..)) {
            let bound = edge.lower_bound_squared(point);
            if nearest
                .iter()
                .zip(CHANNELS)
                .all(|(best, channel)| edge.color & channel == 0 || best.squared + 1e-12 < bound)
            {
                continue;
            }
        }
        let candidate = edge.nearest(point);
        for (best, channel) in nearest.iter_mut().zip(CHANNELS) {
            if edge.color & channel != 0 {
                best.take_closer(candidate);
            }
        }
    }
    let alpha = nearest
        .iter()
        .map(|edge| edge.squared)
        .fold(f64::INFINITY, f64::min)
        .sqrt();
    let [r, g, b] = nearest.map(Distance::pseudo_signed);
    let median = r.min(g).max(r.max(g).min(b));
    // Normalize the median's sign using the whole outline's non-zero winding.
    // Individual channel signs retain their edge extensions through a corner.
    let orient = if (median > 0.0) == inside { 1.0 } else { -1.0 };
    [
        r * orient,
        g * orient,
        b * orient,
        if inside { alpha } else { -alpha },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FontScope, FontSource, GlyphKey,
        raster::{GlyphRasterizer, GlyphVariant},
    };
    use skrifa::{FontRef, MetadataProvider, outline::OutlinePen};

    const SPREAD: u32 = 6;
    const FONT: &[u8] =
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");

    fn contour(path: &mut OutlinePath, points: &[(f32, f32)]) {
        let (&(x, y), rest) = points.split_first().unwrap();
        path.move_to(x, y);
        for &(x, y) in rest {
            path.line_to(x, y);
        }
        path.close();
    }

    fn render(path: &OutlinePath) -> RasterImage {
        let mut image = RasterImage::new();
        Rasterizer::default()
            .render(path, Transform::IDENTITY, SPREAD, 512, &mut image)
            .unwrap();
        image
    }

    fn median([r, g, b, _]: [f64; 4]) -> f64 {
        r.min(g).max(r.max(g).min(b))
    }

    fn bilinear(image: &RasterImage, x: f64, y: f64) -> [f64; 4] {
        let x = x - f64::from(image.placement.left) - 0.5;
        let y = f64::from(image.placement.top) - y - 0.5;
        let at = |col: usize, row: usize| {
            let offset = (row * image.placement.width as usize + col) * 4;
            &image.data[offset..offset + 4]
        };
        let [col, row] = [x.floor() as usize, y.floor() as usize];
        let mix = |a: f64, b: f64, t: f64| a + (b - a) * t;
        std::array::from_fn(|channel| {
            let upper = mix(
                f64::from(at(col, row)[channel]),
                f64::from(at(col + 1, row)[channel]),
                x.fract(),
            );
            let lower = mix(
                f64::from(at(col, row + 1)[channel]),
                f64::from(at(col + 1, row + 1)[channel]),
                x.fract(),
            );
            mix(upper, lower, y.fract())
        })
    }

    #[test]
    fn rgb_reconstructs_convex_and_concave_corners_after_filtering() {
        for (points, inside, outside, boundary, corner) in [
            (
                &[(0.0, 0.0), (8.0, 0.0), (8.0, 8.0), (0.0, 8.0)][..],
                (4.5, 4.5),
                (-1.5, 4.5),
                (0.0, 2.5),
                (0.0, 0.0),
            ),
            (
                &[
                    (0.0, 0.0),
                    (10.0, 0.0),
                    (10.0, 4.0),
                    (4.0, 4.0),
                    (4.0, 10.0),
                    (0.0, 10.0),
                ][..],
                (2.5, 7.5),
                (7.5, 7.5),
                (4.0, 7.5),
                (4.0, 4.0),
            ),
        ] {
            let mut path = OutlinePath::default();
            contour(&mut path, points);
            let image = render(&path);
            let interior = bilinear(&image, inside.0, inside.1);
            let exterior = bilinear(&image, outside.0, outside.1);
            assert!(interior[3] > 128.0 && median(interior) > 128.0);
            assert!(exterior[3] < 128.0 && median(exterior) < 128.0);
            let edge = bilinear(&image, boundary.0, boundary.1);
            assert!((median(edge) - 128.0).abs() <= 1.0 && (edge[3] - 128.0).abs() <= 1.0);
            let corner = bilinear(&image, corner.0, corner.1);
            let rgb_error = (median(corner) - 128.0).abs();
            let alpha_error = (corner[3] - 128.0).abs();
            assert!(
                rgb_error <= 1.0 && alpha_error > rgb_error + 4.0,
                "{corner:?}"
            );
        }
    }

    #[test]
    fn nonzero_winding_keeps_overlaps_filled_and_opposite_contours_open() {
        let mut path = OutlinePath::default();
        contour(
            &mut path,
            &[(0.0, 0.0), (12.0, 0.0), (12.0, 12.0), (0.0, 12.0)],
        );
        contour(
            &mut path,
            &[(8.0, 2.0), (16.0, 2.0), (16.0, 10.0), (8.0, 10.0)],
        );
        contour(&mut path, &[(2.0, 2.0), (2.0, 8.0), (6.0, 8.0), (6.0, 2.0)]);
        let image = render(&path);
        for ((x, y), inside) in [
            ((10.5, 6.5), true),
            ((4.5, 4.5), false),
            ((14.5, 6.5), true),
            ((14.5, 11.5), false),
        ] {
            let texel = bilinear(&image, x, y);
            assert_eq!(
                (texel[3] > 128.0, median(texel) > 128.0),
                (inside, inside),
                "{texel:?}"
            );
        }
    }

    #[test]
    fn smooth_loops_and_teardrops_receive_complete_edge_masks() {
        let mut smooth = OutlinePath::default();
        smooth.move_to(4.0, 0.0);
        smooth.quad_to(8.0, 0.0, 8.0, 4.0);
        smooth.quad_to(8.0, 8.0, 4.0, 8.0);
        smooth.quad_to(0.0, 8.0, 0.0, 4.0);
        smooth.quad_to(0.0, 0.0, 4.0, 0.0);
        smooth.close();
        let mut rasterizer = Rasterizer::default();
        rasterizer
            .build_edges(&smooth, Transform::IDENTITY)
            .unwrap();
        assert!(rasterizer.edges.iter().all(|edge| edge.color == WHITE));

        let mut teardrop = OutlinePath::default();
        teardrop.move_to(0.0, 0.0);
        teardrop.quad_to(6.0, 3.0, 0.0, 8.0);
        teardrop.quad_to(-6.0, 13.0, 0.0, 0.0);
        teardrop.close();
        rasterizer
            .build_edges(&teardrop, Transform::IDENTITY)
            .unwrap();
        let colors: Vec<_> = rasterizer.edges.iter().map(|edge| edge.color).collect();
        assert_eq!(colors, [MAGENTA, WHITE, CYAN]);
    }

    #[test]
    fn quadratic_distance_is_euclidean_and_cubic_conversion_is_bounded() {
        let edge = Edge::new(Curve::Quad(
            Point { x: -1.0, y: 0.0 },
            Point { x: 0.0, y: 2.0 },
            Point { x: 1.0, y: 0.0 },
        ))
        .unwrap();
        let closest = edge.nearest(Point { x: 0.0, y: 0.75 });
        assert!((closest.squared.sqrt() - 0.25).abs() < 1e-6);
        assert!((closest.pseudo_signed() + 0.25).abs() < 1e-6);

        let [a, b, c, d] = [
            Point::ZERO,
            Point { x: 8.0, y: 24.0 },
            Point { x: 20.0, y: 4.0 },
            Point { x: 24.0, y: 0.0 },
        ];
        let mut rasterizer = Rasterizer::default();
        rasterizer.push_cubic(a, b, c, d).unwrap();
        let count = rasterizer.edges.len();
        assert!((2..=4).contains(&count));
        for (index, edge) in rasterizer.edges.iter().enumerate() {
            for step in 0..=16 {
                let param = f64::from(step) / 16.0;
                let t = (index as f64 + param) / count as f64;
                let u = 1.0 - t;
                let exact = a * (u * u * u)
                    + b * (3.0 * u * u * t)
                    + c * (3.0 * u * t * t)
                    + d * (t * t * t);
                let error = exact - edge.point_at(param);
                assert!(error.dot(error).sqrt() <= MAX_CUBIC_ERROR);
            }
        }
    }

    fn source() -> FontSource<'static> {
        FontSource {
            data: FONT,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        }
    }

    fn variant(ch: char) -> GlyphVariant {
        let font = FontRef::from_index(FONT, 0).unwrap();
        GlyphVariant {
            glyph: GlyphKey {
                font_id: 0,
                glyph_id: font.charmap().map(ch).unwrap().to_u32() as u16,
                size_px_q4: 48 * 16,
            },
            stroke_q4: 0,
            subpixel_x: 1,
            hint_mode: false,
        }
    }

    fn ink(image: &RasterImage) -> ([f64; 2], [i32; 4]) {
        let RasterPlacement {
            left, top, width, ..
        } = image.placement;
        let mut weight = 0.0;
        let mut sum = [0.0; 2];
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let channels = if image.content == RasterContent::Mask {
            1
        } else {
            4
        };
        for (index, bytes) in image.data.chunks_exact(channels).enumerate() {
            let coverage = if channels == 1 {
                f64::from(bytes[0]) / 255.0
            } else {
                let rgba = std::array::from_fn(|channel| f64::from(bytes[channel]));
                (0.5 + (median(rgba) - 128.0) * f64::from(SPREAD) / 127.0).clamp(0.0, 1.0)
            };
            let x = left + (index % width as usize) as i32;
            let y = -top + (index / width as usize) as i32;
            sum[0] += (f64::from(x) + 0.5) * coverage;
            sum[1] += (f64::from(y) + 0.5) * coverage;
            weight += coverage;
            if coverage >= 0.5 {
                bounds = [
                    bounds[0].min(x),
                    bounds[1].min(y),
                    bounds[2].max(x),
                    bounds[3].max(y),
                ];
            }
        }
        assert!(weight > 0.0);
        (sum.map(|value| value / weight), bounds)
    }

    #[test]
    fn glyph_baselines_and_ink_match_coverage_with_subpixel_offset_and_skew() {
        let mut rasterizer = GlyphRasterizer::default();
        let mut coverage = RasterImage::new();
        let mut mtsdf = RasterImage::new();
        for skew_degrees in [None, Some(12.0)] {
            for ch in ['T', 'E', 'H', 'O'] {
                let mut glyph = rasterizer
                    .scale(
                        FontScope::new(0, 0),
                        FontSource {
                            skew_degrees,
                            ..source()
                        },
                        variant(ch),
                        512,
                    )
                    .unwrap();
                let mask = glyph.render_into(&mut coverage).unwrap();
                let distance = glyph.rasterize_mtsdf(SPREAD, 512, &mut mtsdf).unwrap();
                assert!(distance.outline && distance.hint_independent);
                let pad = SPREAD as f32;
                assert_eq!(
                    distance.bounds,
                    crate::Rect::new(
                        mask.bounds.x - pad,
                        mask.bounds.y - pad,
                        mask.bounds.width + 2.0 * pad,
                        mask.bounds.height + 2.0 * pad
                    )
                );
                let (center, bounds) = ink(&coverage);
                let (actual_center, actual_bounds) = ink(&mtsdf);
                assert!(
                    center
                        .into_iter()
                        .zip(actual_center)
                        .all(|(a, b)| (a - b).abs() <= 1.0),
                    "{ch}: {center:?}, {actual_center:?}"
                );
                assert!(
                    bounds
                        .into_iter()
                        .zip(actual_bounds)
                        .all(|(a, b)| a.abs_diff(b) <= 1),
                    "{ch}: {bounds:?}, {actual_bounds:?}"
                );
            }
        }
    }

    #[test]
    fn ineligible_and_over_budget_outlines_leave_the_raster_available_for_fallback() {
        let mut rasterizer = GlyphRasterizer::default();
        let mut image = RasterImage::new();
        let plain = variant('T');
        for (font, glyph, extent, has_coverage) in [
            (
                source(),
                GlyphVariant {
                    stroke_q4: 32,
                    ..plain
                },
                512,
                true,
            ),
            (
                FontSource {
                    embolden: true,
                    ..source()
                },
                plain,
                512,
                true,
            ),
            (source(), variant(' '), 512, false),
            (source(), plain, SPREAD * 2 + 1, true),
            (
                FontSource {
                    data: font_test_data::EMBEDDED_BITMAPS,
                    ..source()
                },
                GlyphVariant {
                    glyph: GlyphKey {
                        glyph_id: 1,
                        size_px_q4: 7 * 16,
                        ..plain.glyph
                    },
                    ..plain
                },
                512,
                true,
            ),
        ] {
            let mut scaled = rasterizer
                .scale(FontScope::new(0, 0), font, glyph, 512)
                .unwrap();
            assert!(scaled.rasterize_mtsdf(SPREAD, extent, &mut image).is_none());
            assert!(image.data.is_empty());
            assert_eq!(scaled.render_into(&mut image).is_some(), has_coverage);
        }

        let mut path = OutlinePath::default();
        path.move_to(0.0, 0.0);
        for index in 0..=MAX_SEGMENTS {
            path.line_to((index % 2) as f32 + 1.0, (index % 3) as f32 + 1.0);
        }
        path.close();
        let mut mtsdf = Rasterizer::default();
        assert!(
            mtsdf
                .render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
                .is_none()
        );

        let mut path = OutlinePath::default();
        for _ in 0..=MAX_CONTOURS {
            contour(&mut path, &[(0.0, 0.0), (2.0, 0.0), (0.0, 2.0)]);
        }
        assert!(
            mtsdf
                .render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
                .is_none()
        );

        let mut path = OutlinePath::default();
        contour(
            &mut path,
            &[(0.0, 0.0), (450.0, 1.0), (440.0, 450.0), (2.0, 440.0)],
        );
        contour(&mut path, &[(1.0, 1.0), (4.0, 1.0), (4.0, 4.0), (1.0, 4.0)]);
        assert!(
            mtsdf
                .render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
                .is_none()
        );

        let mut path = OutlinePath::default();
        contour(&mut path, &[(0.0, 0.0), (4.0, 4.0), (8.0, 8.0)]);
        assert!(
            mtsdf
                .render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
                .is_none()
        );
    }
}
