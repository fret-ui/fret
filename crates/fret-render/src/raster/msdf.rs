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

    fn reversed(self) -> Self {
        match self {
            Self::Line(a, b) => Self::Line(b, a),
            Self::Quad(a, b, c) => Self::Quad(c, b, a),
        }
    }

    fn subsegment(self, t0: f64, t1: f64) -> Self {
        match self {
            Self::Line(a, b) => Self::Line(a.lerp(b, t0), a.lerp(b, t1)),
            Self::Quad(a, b, c) => {
                let at = |t| a.lerp(b, t).lerp(b.lerp(c, t), t);
                let p0 = at(t0);
                let p2 = at(t1);
                // Polar form (blossom) of a quadratic Bezier at (t0, t1).
                let p1 = a.lerp(b, t1).lerp(b.lerp(c, t1), t0);
                Self::Quad(p0, p1, p2)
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

    fn tangent_at(&self, t: f64) -> Point {
        (self.linear + self.bend * (2.0 * t)).unit_or(self.directions[0])
    }

    fn aabb_overlaps(&self, other: &Self, tolerance: f64) -> bool {
        self.hull_min.x <= other.hull_max.x + tolerance
            && other.hull_min.x <= self.hull_max.x + tolerance
            && self.hull_min.y <= other.hull_max.y + tolerance
            && other.hull_min.y <= self.hull_max.y + tolerance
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
    raw_edges: Vec<Edge>,
    contours: Vec<std::ops::Range<usize>>,
    crossings: Vec<(f64, i32)>,
    samples: Vec<[f64; 4]>,
    fix_mask: Vec<bool>,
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
        let count_work = |edges: &[Edge]| -> usize {
            edges
                .iter()
                .map(|edge| match edge.curve {
                    Curve::Line(..) => 1,
                    Curve::Quad(..) => 3,
                })
                .sum()
        };
        let edge_work = count_work(&self.edges).max(count_work(&self.raw_edges));
        if texels > MAX_SAMPLE_WORK / edge_work {
            return None;
        }

        let encode = |distance: f64| {
            (128.0_f64 + distance * (127.0 / f64::from(spread)))
                .clamp(0.0, 255.0)
                .round() as u8
        };
        self.samples.clear();
        self.samples.resize(texels, [0.0; 4]);
        let mut has_ink = false;
        let row_stride = width as usize;
        for row in 0..height as usize {
            // Skrifa's Y axis is up, while image rows start at the top.
            let y = f64::from(top) - row as f64 - 0.5;
            self.crossings.clear();
            for edge in &self.raw_edges {
                edge.crossings(y, &mut self.crossings);
            }
            self.crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut crossings = self.crossings.iter().peekable();
            let mut winding = 0;
            let row_start = row * row_stride;
            for column in 0..row_stride {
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
                self.samples[row_start + column] = sample(&self.edges, Point { x, y }, inside);
            }
        }
        if !has_ink {
            image.clear();
            return None;
        }
        error_correction(
            &mut self.samples,
            &mut self.fix_mask,
            row_stride,
            height as usize,
        );
        image.data.resize(texels * 4, 0);
        for (pixel, values) in image
            .data
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(&self.samples)
        {
            *pixel = values.map(encode);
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
        self.raw_edges.clear();
        self.contours.clear();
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
                contour = Some((start, start, self.raw_edges.len()));
                continue;
            }
            let (start, current, first) = contour.as_mut()?;
            let end = match verb {
                Verb::LineTo => {
                    let end = points.next()?;
                    self.push_raw(Curve::Line(*current, end))?;
                    end
                }
                Verb::QuadTo => {
                    let control = points.next()?;
                    let end = points.next()?;
                    self.push_raw(Curve::Quad(*current, control, end))?;
                    end
                }
                Verb::CurveTo => {
                    let b = points.next()?;
                    let c = points.next()?;
                    let end = points.next()?;
                    self.push_raw_cubic(*current, b, c, end)?;
                    end
                }
                Verb::Close => {
                    self.push_raw(Curve::Line(*current, *start))?;
                    let range = *first..self.raw_edges.len();
                    let area = self.raw_edges[range.clone()]
                        .iter()
                        .map(|edge| edge.area_twice(*start))
                        .sum::<f64>();
                    if range.len() < 2 || area.abs() <= f64::EPSILON {
                        self.raw_edges.truncate(*first);
                    } else {
                        self.contours.push(range);
                    }
                    contour = None;
                    continue;
                }
                Verb::MoveTo => unreachable!(),
            };
            *current = end;
        }
        if contour.is_some() || self.raw_edges.is_empty() {
            return None;
        }
        self.resolve_and_color()
    }

    fn push_raw(&mut self, curve: Curve) -> Option<()> {
        if let Some(edge) = Edge::new(curve) {
            if self.raw_edges.len() == MAX_SEGMENTS {
                return None;
            }
            self.raw_edges.push(edge);
        }
        Some(())
    }

    fn push_raw_cubic(&mut self, a: Point, b: Point, c: Point, d: Point) -> Option<()> {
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
            self.push_raw(Curve::Quad(start, mid * 2.0 - (start + end) * 0.5, end))?;
            start = end;
        }
        Some(())
    }

    fn resolve_and_color(&mut self) -> Option<()> {
        const ENDPOINT_TOL: f64 = 1e-4;
        const SPLIT_EPS: f64 = 1e-5;
        let raw_len = self.raw_edges.len();
        let mut splits: Vec<Vec<f64>> = vec![Vec::new(); raw_len];
        let mut any_split = false;

        // Track contour membership and local index so adjacent edges sharing a corner
        // are not misclassified as interior intersections.
        let mut membership = vec![(0_usize, 0_usize, 0_usize); raw_len];
        for (cid, range) in self.contours.iter().enumerate() {
            let len = range.len();
            for (local, idx) in range.clone().enumerate() {
                membership[idx] = (cid, local, len);
            }
        }
        let is_adjacent = |i: usize, j: usize| -> bool {
            let (ci, li, len) = membership[i];
            let (cj, lj, _) = membership[j];
            ci == cj && ((li + 1) % len == lj || (lj + 1) % len == li)
        };

        for i in 0..raw_len {
            for j in (i + 1)..raw_len {
                let a = &self.raw_edges[i];
                let b = &self.raw_edges[j];
                if !a.aabb_overlaps(b, ENDPOINT_TOL) {
                    continue;
                }
                let adjacent = is_adjacent(i, j);
                let (head, tail) = splits.split_at_mut(j);
                let splits_i = &mut head[i];
                let splits_j = &mut tail[0];
                if !collect_intersections(a, b, adjacent, SPLIT_EPS, splits_i, splits_j) {
                    // Unresolvable degenerate curved self-intersection: fall back cleanly to EDT.
                    return None;
                }
                if !splits_i.is_empty() || !splits_j.is_empty() {
                    any_split = true;
                }
            }
        }

        // Fast path: if no edges intersect, verify whether every contour cleanly
        // separates outside from inside without nested same-sign overlap.
        if !any_split {
            let mut all_visible = true;
            let mut contour_flips = Vec::with_capacity(self.contours.len());
            for range in &self.contours {
                let first = range.start;
                let side = classify_edge_visibility(
                    &self.raw_edges,
                    &self.raw_edges[first],
                    &mut self.crossings,
                );
                let Some(left_inside) = side else {
                    all_visible = false;
                    break;
                };
                // Also verify no other edge in the contour is hidden inside another solid.
                if range.clone().skip(1).any(|idx| {
                    classify_edge_visibility(
                        &self.raw_edges,
                        &self.raw_edges[idx],
                        &mut self.crossings,
                    ) != Some(left_inside)
                }) {
                    all_visible = false;
                    break;
                }
                contour_flips.push(!left_inside);
            }
            if all_visible {
                for (range, flip) in self.contours.clone().into_iter().zip(contour_flips) {
                    let first = self.edges.len();
                    if flip {
                        for idx in range.rev() {
                            if let Some(edge) = Edge::new(self.raw_edges[idx].curve.reversed()) {
                                if self.edges.len() == MAX_SEGMENTS {
                                    return None;
                                }
                                self.edges.push(edge);
                            }
                        }
                    } else {
                        for idx in range {
                            if self.edges.len() == MAX_SEGMENTS {
                                return None;
                            }
                            self.edges.push(self.raw_edges[idx]);
                        }
                    }
                    self.color_contour(first)?;
                }
                return (!self.edges.is_empty()).then_some(());
            }
        }

        // General path: split intersecting edges, prune hidden internal segments via
        // non-zero winding, orient surviving visible edges with interior on the left,
        // deduplicate coincident segments, and re-chain into clean closed contours.
        let mut visible: Vec<Edge> = Vec::with_capacity(raw_len);
        for (idx, edge) in self.raw_edges.iter().enumerate() {
            let params = &mut splits[idx];
            params.sort_unstable_by(f64::total_cmp);
            let mut prev = 0.0;
            for &t in params.iter().chain(std::iter::once(&1.0)) {
                if t - prev <= SPLIT_EPS {
                    continue;
                }
                let sub_curve = if prev == 0.0 && t == 1.0 {
                    edge.curve
                } else {
                    edge.curve.subsegment(prev, t)
                };
                prev = t;
                let Some(sub_edge) = Edge::new(sub_curve) else {
                    continue;
                };
                let Some(left_inside) =
                    classify_edge_visibility(&self.raw_edges, &sub_edge, &mut self.crossings)
                else {
                    continue;
                };
                let oriented = if left_inside {
                    sub_edge
                } else {
                    let Some(rev) = Edge::new(sub_edge.curve.reversed()) else {
                        continue;
                    };
                    rev
                };
                let mid = oriented.point_at(0.5);
                let duplicate = visible.iter().any(|existing| {
                    points_close(existing.start, oriented.start, 1e-3)
                        && points_close(existing.end, oriented.end, 1e-3)
                        && points_close(existing.point_at(0.5), mid, 1e-3)
                });
                if !duplicate {
                    if visible.len() == MAX_SEGMENTS {
                        return None;
                    }
                    visible.push(oriented);
                }
            }
        }

        if visible.is_empty() {
            return None;
        }
        let mut used = vec![false; visible.len()];
        let mut contour_count = 0;
        for start_idx in 0..visible.len() {
            if used[start_idx] {
                continue;
            }
            contour_count += 1;
            if contour_count > MAX_CONTOURS {
                return None;
            }
            let first_out = self.edges.len();
            let chain_start = visible[start_idx].start;
            let mut curr_idx = start_idx;
            loop {
                used[curr_idx] = true;
                if self.edges.len() == MAX_SEGMENTS {
                    return None;
                }
                let curr = visible[curr_idx];
                self.edges.push(curr);
                if points_close(curr.end, chain_start, 2e-3) && self.edges.len() > first_out {
                    // Snap closed if no unvisited branch continues from this kiss point,
                    // or when the contour has already returned to its opening vertex.
                    break;
                }
                let incoming_back = curr.directions[1] * -1.0;
                let mut best_next: Option<(usize, f64, f64)> = None;
                for (cand_idx, cand) in visible.iter().enumerate() {
                    if used[cand_idx] {
                        continue;
                    }
                    let gap = (cand.start - curr.end).dot(cand.start - curr.end);
                    if gap > 2e-3 * 2e-3 {
                        continue;
                    }
                    // Prefer the sharpest CCW turn from incoming_back so face-tracing
                    // keeps the interior strictly on the left at kiss vertices.
                    let angle = incoming_back
                        .cross(cand.directions[0])
                        .atan2(incoming_back.dot(cand.directions[0]))
                        .rem_euclid(std::f64::consts::TAU);
                    let replace = match best_next {
                        None => true,
                        Some((_, best_angle, best_gap)) => {
                            angle < best_angle - 1e-6
                                || ((angle - best_angle).abs() <= 1e-6 && gap < best_gap)
                        }
                    };
                    if replace {
                        best_next = Some((cand_idx, angle, gap));
                    }
                }
                let Some((next_idx, _, _)) = best_next else {
                    // Open/broken chain: fall back cleanly to EDT rather than rendering artifacts.
                    return None;
                };
                curr_idx = next_idx;
            }
            self.color_contour(first_out)?;
        }
        (!self.edges.is_empty()).then_some(())
    }

    fn color_contour(&mut self, first: usize) -> Option<()> {
        let edges = &self.edges[first..];
        let origin = edges.first()?.start;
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

fn points_close(a: Point, b: Point, tol: f64) -> bool {
    let d = a - b;
    d.dot(d) <= tol * tol
}

fn winding_at(edges: &[Edge], point: Point, crossings: &mut Vec<(f64, i32)>) -> i32 {
    crossings.clear();
    for edge in edges {
        edge.crossings(point.y, crossings);
    }
    crossings
        .iter()
        .filter(|&&(cross_x, _)| cross_x <= point.x)
        .map(|&(_, change)| change)
        .sum()
}

/// Returns `Some(true)` if the glyph interior lies on the left of `edge`, `Some(false)` if it
/// lies on the right, and `None` if both sides have the same non-zero winding (hidden internal
/// overlap edge or zero-area seam).
fn classify_edge_visibility(
    raw_edges: &[Edge],
    edge: &Edge,
    crossings: &mut Vec<(f64, i32)>,
) -> Option<bool> {
    const PROBE_TS: [f64; 3] = [0.4317, 0.5683, 0.2913];
    const NORMAL_EPS: f64 = 1e-3;
    let mut votes_left = 0_u8;
    let mut votes_right = 0_u8;
    for t in PROBE_TS {
        let mid = edge.point_at(t);
        let tan = edge.tangent_at(t);
        let left_normal = Point {
            x: -tan.y,
            y: tan.x,
        };
        let left_inside = winding_at(raw_edges, mid + left_normal * NORMAL_EPS, crossings) != 0;
        let right_inside = winding_at(raw_edges, mid - left_normal * NORMAL_EPS, crossings) != 0;
        match (left_inside, right_inside) {
            (true, false) => votes_left += 1,
            (false, true) => votes_right += 1,
            _ => {}
        }
    }
    if votes_left >= 2 && votes_right == 0 {
        Some(true)
    } else if votes_right >= 2 && votes_left == 0 {
        Some(false)
    } else {
        None
    }
}

fn push_split(splits: &mut Vec<f64>, t: f64, eps: f64) {
    if t > eps && t < 1.0 - eps {
        splits.push(t);
    }
}

fn collect_intersections(
    a: &Edge,
    b: &Edge,
    adjacent: bool,
    split_eps: f64,
    splits_a: &mut Vec<f64>,
    splits_b: &mut Vec<f64>,
) -> bool {
    match (a.curve, b.curve) {
        (Curve::Line(a0, a1), Curve::Line(b0, b1)) => {
            line_line_intersections(a0, a1, b0, b1, adjacent, split_eps, splits_a, splits_b);
            true
        }
        (Curve::Line(a0, a1), Curve::Quad(..)) => {
            line_quad_intersections(a0, a1, b, adjacent, split_eps, splits_a, splits_b);
            true
        }
        (Curve::Quad(..), Curve::Line(b0, b1)) => {
            line_quad_intersections(b0, b1, a, adjacent, split_eps, splits_b, splits_a);
            true
        }
        (Curve::Quad(..), Curve::Quad(..)) => {
            quad_quad_intersections(a, b, adjacent, split_eps, splits_a, splits_b)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn line_line_intersections(
    a0: Point,
    a1: Point,
    b0: Point,
    b1: Point,
    adjacent: bool,
    split_eps: f64,
    splits_a: &mut Vec<f64>,
    splits_b: &mut Vec<f64>,
) {
    let da = a1 - a0;
    let db = b1 - b0;
    let denom = da.cross(db);
    let tol = 1e-4;
    if denom.abs() > 1e-10 {
        let diff = b0 - a0;
        let u = diff.cross(db) / denom;
        let v = diff.cross(da) / denom;
        if (-tol..=1.0 + tol).contains(&u) && (-tol..=1.0 + tol).contains(&v) {
            let u_inner = u > split_eps && u < 1.0 - split_eps;
            let v_inner = v > split_eps && v < 1.0 - split_eps;
            if (!adjacent || u_inner || v_inner) && (u_inner || v_inner) {
                push_split(splits_a, u, split_eps);
                push_split(splits_b, v, split_eps);
            }
        }
        return;
    }
    // Collinear overlap check.
    let len_a2 = da.dot(da);
    let len_b2 = db.dot(db);
    if len_a2 <= 1e-12 || len_b2 <= 1e-12 {
        return;
    }
    if (b0 - a0).cross(da).abs() > 1e-4 * len_a2.sqrt() {
        return;
    }
    for p in [b0, b1] {
        let u = (p - a0).dot(da) / len_a2;
        push_split(splits_a, u, split_eps);
    }
    for p in [a0, a1] {
        let v = (p - b0).dot(db) / len_b2;
        push_split(splits_b, v, split_eps);
    }
}

#[allow(clippy::too_many_arguments)]
fn line_quad_intersections(
    a0: Point,
    a1: Point,
    quad: &Edge,
    adjacent: bool,
    split_eps: f64,
    splits_line: &mut Vec<f64>,
    splits_quad: &mut Vec<f64>,
) {
    let da = a1 - a0;
    let len_a2 = da.dot(da);
    if len_a2 <= 1e-12 {
        return;
    }
    let qa = quad.bend.cross(da);
    let qb = quad.linear.cross(da);
    let qc = (quad.start - a0).cross(da);
    let mut roots = [f64::NAN; 2];
    if qa.abs() <= 1e-12 {
        if qb.abs() > 1e-12 {
            roots[0] = -qc / qb;
        }
    } else {
        let disc = qb * qb - 4.0 * qa * qc;
        if disc >= 0.0 {
            roots = quadratic_roots(qa, qb, qc);
        }
    }
    let tol = 1e-4;
    for t in roots {
        if !t.is_finite() || !(-tol..=1.0 + tol).contains(&t) {
            continue;
        }
        let tc = t.clamp(0.0, 1.0);
        let pt = quad.point_at(tc);
        let u = (pt - a0).dot(da) / len_a2;
        if !(-tol..=1.0 + tol).contains(&u) {
            continue;
        }
        let line_pt = a0 + da * u.clamp(0.0, 1.0);
        if !points_close(pt, line_pt, 1e-3) {
            continue;
        }
        let u_inner = u > split_eps && u < 1.0 - split_eps;
        let t_inner = t > split_eps && t < 1.0 - split_eps;
        if (!adjacent || u_inner || t_inner) && (u_inner || t_inner) {
            push_split(splits_line, u, split_eps);
            push_split(splits_quad, t, split_eps);
        }
    }
}

fn quad_quad_intersections(
    a: &Edge,
    b: &Edge,
    adjacent: bool,
    split_eps: f64,
    splits_a: &mut Vec<f64>,
    splits_b: &mut Vec<f64>,
) -> bool {
    const MAX_DEPTH: u8 = 10;
    const MAX_STACK: usize = 128;
    const MAX_FOUND: usize = 8;
    let mut found = 0_usize;
    let mut stack = Vec::with_capacity(32);
    stack.push((0.0_f64, 1.0_f64, 0.0_f64, 1.0_f64, 0_u8));
    while let Some((a0, a1, b0, b1, depth)) = stack.pop() {
        let Some(ea) = Edge::new(a.curve.subsegment(a0, a1)) else {
            continue;
        };
        let Some(eb) = Edge::new(b.curve.subsegment(b0, b1)) else {
            continue;
        };
        if !ea.aabb_overlaps(&eb, 1e-4) {
            continue;
        }
        let a_span = (ea.hull_max.x - ea.hull_min.x).max(ea.hull_max.y - ea.hull_min.y);
        let b_span = (eb.hull_max.x - eb.hull_min.x).max(eb.hull_max.y - eb.hull_min.y);
        if depth >= MAX_DEPTH || (a_span <= 1e-3 && b_span <= 1e-3) {
            let ta = a0.midpoint(a1);
            let tb = b0.midpoint(b1);
            let a_inner = ta > split_eps && ta < 1.0 - split_eps;
            let b_inner = tb > split_eps && tb < 1.0 - split_eps;
            if adjacent && !a_inner && !b_inner {
                continue;
            }
            if !points_close(a.point_at(ta), b.point_at(tb), 2e-3) {
                continue;
            }
            let duplicate = splits_a.iter().any(|&prev| (prev - ta).abs() < 2e-3)
                && splits_b.iter().any(|&prev| (prev - tb).abs() < 2e-3);
            if !duplicate && (a_inner || b_inner) {
                found += 1;
                if found > MAX_FOUND {
                    return false;
                }
                push_split(splits_a, ta, split_eps);
                push_split(splits_b, tb, split_eps);
            }
            continue;
        }
        if stack.len() + 4 > MAX_STACK {
            return false;
        }
        let am = a0.midpoint(a1);
        let bm = b0.midpoint(b1);
        let next = depth + 1;
        stack.push((a0, am, b0, bm, next));
        stack.push((a0, am, bm, b1, next));
        stack.push((am, a1, b0, bm, next));
        stack.push((am, a1, bm, b1, next));
    }
    true
}

fn median3(r: f64, g: f64, b: f64) -> f64 {
    r.min(g).max(r.max(g).min(b))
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
    [r, g, b, if inside { alpha } else { -alpha }]
}

/// Eliminates MSDF bilinear channel-clash artifacts without dulling sharp corners.
/// Only replaces texels where RGB's median disagrees with the exact true-SDF sign or where
/// two channels jump discontinuously past the 1-Lipschitz step bound and create a false
/// bilinear zero-crossing between same-sign neighbors.
fn error_correction(
    samples: &mut [[f64; 4]],
    fix_mask: &mut Vec<bool>,
    width: usize,
    height: usize,
) {
    fix_mask.clear();
    fix_mask.resize(samples.len(), false);

    // 1. Direct sign agreement check against the exact non-zero winding SDF in alpha.
    for (idx, &[r, g, b, a]) in samples.iter().enumerate() {
        let med = median3(r, g, b);
        if (med > 0.0) != (a > 0.0) && a.abs() > 1e-4 && (med - a).abs() > 0.05 {
            fix_mask[idx] = true;
        }
    }

    // 2. Pairwise channel-clash check across horizontal, vertical, and diagonal neighbors.
    let check_pair =
        |samples: &[[f64; 4]], fix_mask: &mut [bool], i: usize, j: usize, step: f64| {
            let p = samples[i];
            let q = samples[j];
            if (p[3] > 0.0) == (q[3] > 0.0) {
                let expected_inside = p[3] > 0.0;
                // Opposite-direction channel swaps between same-side neighbors can create a
                // false interior hairline or narrow-gap bridge even when each channel step is
                // under 1 texel, while true corners never overshoot 0 by > 0.05 on same-side pairs.
                let mut has_pos = false;
                let mut has_neg = false;
                for c in 0..3 {
                    let d = q[c] - p[c];
                    if d > 0.05 {
                        has_pos = true;
                    } else if d < -0.05 {
                        has_neg = true;
                    }
                }
                if !has_pos || !has_neg {
                    return;
                }
                for t in [0.25_f64, 0.5, 0.75] {
                    let u = 1.0 - t;
                    let mr = p[0] * u + q[0] * t;
                    let mg = p[1] * u + q[1] * t;
                    let mb = p[2] * u + q[2] * t;
                    let med = median3(mr, mg, mb);
                    let false_flip = if expected_inside {
                        med < -0.05
                    } else {
                        med > 0.05
                    };
                    if false_flip {
                        fix_mask[i] = true;
                        fix_mask[j] = true;
                        return;
                    }
                }
            } else {
                // Across a real boundary, a discontinuous opposite-sign multi-channel swap
                // can still create a false notch when the interpolated median diverges far
                // from the true SDF midpoint.
                let threshold = step * 1.001;
                let mut pos_jump = 0_u8;
                let mut neg_jump = 0_u8;
                for c in 0..3 {
                    let d = q[c] - p[c];
                    if d > threshold {
                        pos_jump += 1;
                    } else if d < -threshold {
                        neg_jump += 1;
                    }
                }
                if pos_jump > 0 && neg_jump > 0 {
                    let mr = 0.5 * (p[0] + q[0]);
                    let mg = 0.5 * (p[1] + q[1]);
                    let mb = 0.5 * (p[2] + q[2]);
                    let ma = 0.5 * (p[3] + q[3]);
                    if (median3(mr, mg, mb) - ma).abs() > step {
                        fix_mask[i] = true;
                        fix_mask[j] = true;
                    }
                }
            }
        };

    let diag = std::f64::consts::SQRT_2;
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            if x + 1 < width {
                check_pair(samples, fix_mask, i, i + 1, 1.0);
            }
            if y + 1 < height {
                let down = (y + 1) * width + x;
                check_pair(samples, fix_mask, i, down, 1.0);
                if x + 1 < width {
                    check_pair(samples, fix_mask, i, down + 1, diag);
                    // Also check interior bilinear samples of a 2x2 cell when all four corners
                    // lie strictly on the same true side, catching 3-way channel pinholes that
                    // survive pairwise edge checks.
                    let c00 = samples[i];
                    let c10 = samples[i + 1];
                    let c01 = samples[down];
                    let c11 = samples[down + 1];
                    let expected_inside = c00[3] > 0.0;
                    if [c10, c01, c11]
                        .iter()
                        .all(|c| (c[3] > 0.0) == expected_inside)
                    {
                        let mut pinhole = false;
                        for (u, v) in [
                            (0.5_f64, 0.5_f64),
                            (0.25, 0.25),
                            (0.75, 0.25),
                            (0.25, 0.75),
                            (0.75, 0.75),
                        ] {
                            let w00 = (1.0 - u) * (1.0 - v);
                            let w10 = u * (1.0 - v);
                            let w01 = (1.0 - u) * v;
                            let w11 = u * v;
                            let mr = c00[0] * w00 + c10[0] * w10 + c01[0] * w01 + c11[0] * w11;
                            let mg = c00[1] * w00 + c10[1] * w10 + c01[1] * w01 + c11[1] * w11;
                            let mb = c00[2] * w00 + c10[2] * w10 + c01[2] * w01 + c11[2] * w11;
                            let med = median3(mr, mg, mb);
                            if (expected_inside && med < -0.02) || (!expected_inside && med > 0.02)
                            {
                                pinhole = true;
                                break;
                            }
                        }
                        if pinhole {
                            fix_mask[i] = true;
                            fix_mask[i + 1] = true;
                            fix_mask[down] = true;
                            fix_mask[down + 1] = true;
                        }
                    }
                }
                if x > 0 {
                    check_pair(samples, fix_mask, i, down - 1, diag);
                }
            }
        }
    }

    for (sample, &fix) in samples.iter_mut().zip(fix_mask.iter()) {
        if fix {
            let a = sample[3];
            *sample = [a, a, a, a];
        }
    }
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
            ((8.0, 6.0), true),
            ((12.0, 6.0), true),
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
        rasterizer.push_raw_cubic(a, b, c, d).unwrap();
        let count = rasterizer.raw_edges.len();
        assert!((2..=4).contains(&count));
        for (index, edge) in rasterizer.raw_edges.iter().enumerate() {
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
