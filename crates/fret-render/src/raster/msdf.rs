//! Edge-colored signed distances for filled glyph outlines.

use std::ops::{Add, Mul, Sub};

use zeno::{Transform, Verb};

use super::MtsdfFallbackReason as Reason;
use super::{RasterContent, RasterImage, RasterPlacement, outline::OutlinePath};

const MAX_SEGMENTS: usize = 1024;
const _: () = assert!(MAX_SEGMENTS <= u16::MAX as usize);
const MAX_CONTOURS: usize = 128;
// Bounds texels and local edge work, charging extra for quadratic solves.
const MAX_SAMPLE_WORK: usize = 1 << 20;
// Bounds intersection, subdivision, visibility-probe, and re-chaining work before sampling.
const MAX_PREP_WORK: usize = 262_144;
const MAX_TOTAL_SPLITS: usize = MAX_SEGMENTS * 4;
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
        let curve = match curve {
            Curve::Quad(a, b, c) => {
                let chord = c - a;
                let len_sq = chord.dot(chord);
                let ab = b - a;
                let proj = ab.dot(chord);
                if len_sq > 0.0
                    && ab.cross(chord).abs() <= 1e-6 * len_sq.sqrt()
                    && (-1e-9 * len_sq..=(1.0 + 1e-9) * len_sq).contains(&proj)
                {
                    Curve::Line(a, c)
                } else {
                    Curve::Quad(a, b, c)
                }
            }
            line @ Curve::Line(..) => line,
        };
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

const ENDPOINT_TOL: f64 = 1e-4;
const BUCKETS: usize = 32;
const CELL: usize = 8;

#[derive(Default)]
struct YIndex {
    base: f64,
    scale: f64,
    bands: [Vec<u16>; BUCKETS],
    starts: [Vec<u16>; BUCKETS],
}

impl YIndex {
    fn build(&mut self, edges: &[Edge]) {
        debug_assert!(edges.len() <= usize::from(u16::MAX));
        for band in self.bands.iter_mut().chain(&mut self.starts) {
            band.clear();
        }
        self.base = edges
            .iter()
            .map(|e| e.hull_min.y)
            .fold(f64::INFINITY, f64::min);
        let end = edges
            .iter()
            .map(|e| e.hull_max.y)
            .fold(f64::NEG_INFINITY, f64::max);
        self.scale = BUCKETS as f64 / (end - self.base).max(ENDPOINT_TOL);
        for (i, edge) in edges.iter().enumerate() {
            let range = self.range(edge);
            self.starts[*range.start()].push(i as u16);
            for band in range {
                self.bands[band].push(i as u16);
            }
        }
    }

    fn band(&self, y: f64) -> usize {
        (((y - self.base) * self.scale) as usize).min(BUCKETS - 1)
    }

    fn range(&self, edge: &Edge) -> std::ops::RangeInclusive<usize> {
        self.band(edge.hull_min.y)..=self.band(edge.hull_max.y + ENDPOINT_TOL)
    }

    fn at(&self, y: f64) -> &[u16] {
        &self.bands[self.band(y)]
    }

    // Visit a pair only in its first shared band, even for tall stems.
    fn later_overlaps<'a>(
        &'a self,
        edges: &'a [Edge],
        i: usize,
    ) -> impl Iterator<Item = usize> + 'a {
        let range = self.range(&edges[i]);
        let first = *range.start();
        range.flat_map(move |band| {
            // Each list is sorted by edge index. Later bands only contribute
            // intervals that were not active in any previous band.
            let candidates = if band == first {
                &self.bands[band]
            } else {
                &self.starts[band]
            };
            let start = candidates.partition_point(|&j| usize::from(j) <= i);
            candidates[start..].iter().copied().map(usize::from)
        })
    }
}

/// Compressed rows of edge indices in original contour order, one row per cell.
#[derive(Default)]
struct SampleGrid {
    cell_offsets: Vec<u32>,
    cell_edges: Vec<u16>,
    columns: usize,
}

impl SampleGrid {
    fn build(&mut self, edges: &[Edge], placement: RasterPlacement, radius: f64) -> Option<()> {
        debug_assert!(edges.len() <= usize::from(u16::MAX));
        let RasterPlacement {
            left,
            top,
            width,
            height,
        } = placement;
        let (width, height) = (width as usize, height as usize);
        let columns = width.div_ceil(CELL);
        let rows = height.div_ceil(CELL);
        self.columns = columns;
        self.cell_offsets.clear();
        self.cell_offsets.resize(columns * rows + 1, 0);
        // Map padded hulls into image space. Image rows increase downwards.
        let cells = |edge: &Edge| {
            let cell = |v: f64| v as usize / CELL;
            let x0 = cell(edge.hull_min.x - f64::from(left) - radius);
            let x1 = cell(edge.hull_max.x - f64::from(left) + radius).min(columns - 1);
            let y0 = cell(f64::from(top) - edge.hull_max.y - radius);
            let y1 = cell(f64::from(top) - edge.hull_min.y + radius).min(rows - 1);
            (y0..=y1).flat_map(move |y| (x0..=x1).map(move |x| (x, y)))
        };
        let mut remaining = MAX_SAMPLE_WORK;
        for edge in edges {
            let weight = match edge.curve {
                Curve::Line(..) => 1,
                Curve::Quad(..) => 3,
            };
            for (x, y) in cells(edge) {
                let area = CELL.min(width - x * CELL) * CELL.min(height - y * CELL);
                remaining = remaining.checked_sub(area * weight)?;
                self.cell_offsets[y * columns + x] += 1;
            }
        }
        // Convert counts to ends, then fill backwards to leave the starts in place.
        let mut total = 0;
        for offset in &mut self.cell_offsets {
            total += *offset;
            *offset = total;
        }
        self.cell_edges.resize(total as usize, 0);
        for (i, edge) in edges.iter().enumerate().rev() {
            for (x, y) in cells(edge) {
                let start = &mut self.cell_offsets[y * columns + x];
                *start -= 1;
                self.cell_edges[*start as usize] = i as u16;
            }
        }
        Some(())
    }

    fn cell(&self, column: usize, row: usize) -> &[u16] {
        let cell = (row / CELL) * self.columns + column / CELL;
        &self.cell_edges[self.cell_offsets[cell] as usize..self.cell_offsets[cell + 1] as usize]
    }
}

#[derive(Default)]
pub(super) struct Rasterizer {
    index: YIndex,
    grid: SampleGrid,
    edges: Vec<Edge>,
    raw_edges: Vec<Edge>,
    contours: Vec<std::ops::Range<usize>>,
    contour_flips: Vec<bool>,
    membership: Vec<(usize, usize, usize)>,
    splits: Vec<Vec<f64>>,
    visible: Vec<Edge>,
    used: Vec<bool>,
    quad_stack: Vec<(f64, f64, f64, f64, u8)>,
    crossings: Vec<(f64, i32)>,
    samples: Vec<[f64; 4]>,
    fix_mask: Vec<bool>,
}

struct PrepBudget {
    exhausted: bool,
    remaining: usize,
    splits: usize,
}

impl PrepBudget {
    fn new() -> Self {
        Self {
            remaining: MAX_PREP_WORK,
            exhausted: false,
            splits: 0,
        }
    }

    fn charge(&mut self, units: usize) -> Option<()> {
        if units > self.remaining {
            self.exhausted = true;
            return None;
        }
        self.remaining -= units;
        Some(())
    }

    fn record_split(&mut self) -> Option<()> {
        if self.splits >= MAX_TOTAL_SPLITS {
            self.exhausted = true;
            return None;
        }
        self.splits += 1;
        self.charge(1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeVisibility {
    LeftInside,
    RightInside,
    Hidden,
}

fn is_degenerate_contour(edges: &[Edge]) -> bool {
    if edges.len() < 2 {
        return true;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let origin = edges[0].start;
    let mut farthest = Point::ZERO;
    let mut max_dist_sq = 0.0_f64;
    let mut consider = |p: Point| {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
        let d = p - origin;
        let dist_sq = d.dot(d);
        if dist_sq > max_dist_sq {
            max_dist_sq = dist_sq;
            farthest = d;
        }
    };
    for edge in edges {
        consider(edge.start);
        if let Curve::Quad(_, control, _) = edge.curve {
            consider(control);
        }
        consider(edge.end);
    }
    if max_x - min_x <= 1e-6 || max_y - min_y <= 1e-6 || max_dist_sq <= 1e-12 {
        return true;
    }
    let axis = farthest * max_dist_sq.sqrt().recip();
    let collinear = |p: Point| (p - origin).cross(axis).abs() <= 1e-6;
    edges.iter().all(|edge| {
        collinear(edge.start)
            && collinear(edge.end)
            && match edge.curve {
                Curve::Line(..) => true,
                Curve::Quad(_, control, _) => collinear(control),
            }
    })
}

fn curve_hull(curve: Curve) -> (Point, Point) {
    match curve {
        Curve::Line(a, b) => (
            Point {
                x: a.x.min(b.x),
                y: a.y.min(b.y),
            },
            Point {
                x: a.x.max(b.x),
                y: a.y.max(b.y),
            },
        ),
        Curve::Quad(a, b, c) => (
            Point {
                x: a.x.min(b.x).min(c.x),
                y: a.y.min(b.y).min(c.y),
            },
            Point {
                x: a.x.max(b.x).max(c.x),
                y: a.y.max(b.y).max(c.y),
            },
        ),
    }
}

fn hull_overlaps(a_min: Point, a_max: Point, b_min: Point, b_max: Point, tolerance: f64) -> bool {
    a_min.x <= b_max.x + tolerance
        && b_min.x <= a_max.x + tolerance
        && a_min.y <= b_max.y + tolerance
        && b_min.y <= a_max.y + tolerance
}

impl Rasterizer {
    pub(super) fn render(
        &mut self,
        path: &OutlinePath,
        transform: Transform,
        spread: u32,
        max_extent: u32,
        image: &mut RasterImage,
    ) -> Result<(), Reason> {
        image.clear();
        let bounds = path.bounds(transform).ok_or(Reason::Geometry)?;
        if bounds.width() <= 0.0 || bounds.height() <= 0.0 || spread == 0 {
            return Err(Reason::Geometry);
        }
        let padding = i32::try_from(spread).map_err(|_| Reason::ExtentLimit)?;
        // Match Zeno's bottom-left mask placement, including the pen offset.
        let width = (bounds.max.x.ceil() - bounds.min.x.floor()) as u32;
        let height = (bounds.max.y.ceil() - bounds.min.y.floor()) as u32;
        let width = width.checked_add(2 * spread).ok_or(Reason::ExtentLimit)?;
        let height = height.checked_add(2 * spread).ok_or(Reason::ExtentLimit)?;
        if width.max(height) > max_extent {
            return Err(Reason::ExtentLimit);
        }
        let left = (bounds.min.x.floor() as i32)
            .checked_sub(padding)
            .ok_or(Reason::ExtentLimit)?;
        let top = (bounds.max.y.ceil() as i32)
            .checked_add(padding)
            .ok_or(Reason::ExtentLimit)?;
        let texels = (width as usize)
            .checked_mul(height as usize)
            .ok_or(Reason::ExtentLimit)?;
        if texels > MAX_SAMPLE_WORK {
            return Err(Reason::SampleBudget);
        }
        let placement = RasterPlacement {
            left,
            top,
            width,
            height,
        };
        self.prepare(path, transform)?;
        let radius = f64::from(spread) + 2.0;
        self.grid
            .build(&self.edges, placement, radius)
            .ok_or(Reason::SampleBudget)?;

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
            for &idx in self.index.at(y) {
                self.raw_edges[usize::from(idx)].crossings(y, &mut self.crossings);
            }
            self.crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut crossings = self.crossings.iter().peekable();
            let mut winding = 0;
            let row_start = row * row_stride;
            for column in (0..row_stride).step_by(CELL) {
                let indices = self.grid.cell(column, row);
                let end = (column + CELL).min(row_stride);
                for column in column..end {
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
                    if indices.is_empty() {
                        // Hidden or sub-probe-width raw edges can still change winding.
                        let far = [if inside { radius } else { -radius }; 4];
                        let cell_end_x = f64::from(left) + (end - 1) as f64 + 0.5;
                        if crossings.peek().is_none_or(|&&(cx, _)| cx > cell_end_x) {
                            self.samples[row_start + column..row_start + end].fill(far);
                            break;
                        }
                        self.samples[row_start + column] = far;
                        continue;
                    }
                    self.samples[row_start + column] =
                        sample(&self.edges, indices, Point { x, y }, inside, radius);
                }
            }
        }
        if !has_ink {
            return Err(Reason::Geometry);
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
        image.placement = placement;
        Ok(())
    }

    fn prepare(&mut self, path: &OutlinePath, transform: Transform) -> Result<(), Reason> {
        self.build_edges(path, transform).ok_or(Reason::Geometry)?;
        self.index.build(&self.raw_edges);
        let mut budget = PrepBudget::new();
        self.resolve_and_color(&mut budget)
            .ok_or(if budget.exhausted {
                Reason::PrepBudget
            } else {
                Reason::Geometry
            })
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
                    if is_degenerate_contour(&self.raw_edges[range.clone()]) {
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
        Some(())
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

    fn resolve_and_color(&mut self, budget: &mut PrepBudget) -> Option<()> {
        const SPLIT_EPS: f64 = 1e-5;
        let raw_len = self.raw_edges.len();
        if self.splits.len() < raw_len {
            self.splits.resize_with(raw_len, Vec::new);
        }
        for slot in &mut self.splits[..raw_len] {
            slot.clear();
        }
        let mut any_split = false;

        // Track contour membership and local index so adjacent edges sharing a corner
        // are not misclassified as interior intersections.
        self.membership.clear();
        self.membership.resize(raw_len, (0, 0, 0));
        for (cid, range) in self.contours.iter().enumerate() {
            let len = range.len();
            for (local, idx) in range.clone().enumerate() {
                self.membership[idx] = (cid, local, len);
            }
        }
        let membership = &self.membership;
        let is_adjacent = |i: usize, j: usize| -> bool {
            let (ci, li, len) = membership[i];
            let (cj, lj, _) = membership[j];
            ci == cj && ((li + 1) % len == lj || (lj + 1) % len == li)
        };

        for i in 0..raw_len {
            for j in self.index.later_overlaps(&self.raw_edges, i) {
                let a = &self.raw_edges[i];
                let b = &self.raw_edges[j];
                if !a.aabb_overlaps(b, ENDPOINT_TOL) {
                    continue;
                }
                budget.charge(1)?;
                let adjacent = is_adjacent(i, j);
                let (head, tail) = self.splits[..raw_len].split_at_mut(j);
                let splits_i = &mut head[i];
                let splits_j = &mut tail[0];
                if !collect_intersections(
                    a,
                    b,
                    adjacent,
                    SPLIT_EPS,
                    (splits_i, splits_j),
                    &mut self.quad_stack,
                    budget,
                ) {
                    // Unresolvable crossing or preprocessing budget exhausted: fall back cleanly to EDT.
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
            self.contour_flips.clear();
            for range in &self.contours {
                let first = range.start;
                let side = classify_edge_visibility(
                    &self.index,
                    &self.raw_edges,
                    &self.raw_edges[first],
                    &mut self.crossings,
                    budget,
                )?;
                let left_inside = match side {
                    EdgeVisibility::LeftInside => true,
                    EdgeVisibility::RightInside => false,
                    EdgeVisibility::Hidden => {
                        all_visible = false;
                        break;
                    }
                };
                // Also verify no other edge in the contour is hidden inside another solid.
                for idx in range.clone().skip(1) {
                    let next_side = classify_edge_visibility(
                        &self.index,
                        &self.raw_edges,
                        &self.raw_edges[idx],
                        &mut self.crossings,
                        budget,
                    )?;
                    if next_side != side {
                        all_visible = false;
                        break;
                    }
                }
                if !all_visible {
                    break;
                }
                self.contour_flips.push(!left_inside);
            }
            if all_visible {
                for contour_idx in 0..self.contours.len() {
                    let range = self.contours[contour_idx].clone();
                    let flip = self.contour_flips[contour_idx];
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
        self.visible.clear();
        for (idx, edge) in self.raw_edges.iter().enumerate() {
            let params = &mut self.splits[idx];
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
                let left_inside = match classify_edge_visibility(
                    &self.index,
                    &self.raw_edges,
                    &sub_edge,
                    &mut self.crossings,
                    budget,
                )? {
                    EdgeVisibility::LeftInside => true,
                    EdgeVisibility::RightInside => false,
                    EdgeVisibility::Hidden => continue,
                };
                let oriented = if left_inside {
                    sub_edge
                } else {
                    let Some(rev) = Edge::new(sub_edge.curve.reversed()) else {
                        continue;
                    };
                    rev
                };
                budget.charge(self.visible.len().max(1))?;
                let mid = oriented.point_at(0.5);
                let duplicate = self.visible.iter().any(|existing| {
                    points_close(existing.start, oriented.start, 1e-3)
                        && points_close(existing.end, oriented.end, 1e-3)
                        && points_close(existing.point_at(0.5), mid, 1e-3)
                });
                if !duplicate {
                    if self.visible.len() == MAX_SEGMENTS {
                        return None;
                    }
                    self.visible.push(oriented);
                }
            }
        }

        let visible_len = self.visible.len();
        if visible_len == 0 {
            return None;
        }
        self.used.clear();
        self.used.resize(visible_len, false);
        let mut contour_count = 0;
        for start_idx in 0..visible_len {
            if self.used[start_idx] {
                continue;
            }
            contour_count += 1;
            if contour_count > MAX_CONTOURS {
                return None;
            }
            let first_out = self.edges.len();
            let chain_start = self.visible[start_idx].start;
            let mut curr_idx = start_idx;
            loop {
                self.used[curr_idx] = true;
                if self.edges.len() == MAX_SEGMENTS {
                    return None;
                }
                let curr = self.visible[curr_idx];
                self.edges.push(curr);
                if points_close(curr.end, chain_start, 2e-3) && self.edges.len() > first_out {
                    // Snap closed when the contour returns to its opening vertex.
                    break;
                }
                budget.charge(visible_len)?;
                let incoming_back = curr.directions[1] * -1.0;
                let mut best_next: Option<(usize, f64, f64)> = None;
                for (cand_idx, cand) in self.visible.iter().enumerate() {
                    if self.used[cand_idx] {
                        continue;
                    }
                    let gap = (cand.start - curr.end).dot(cand.start - curr.end);
                    if gap > 2e-3 * 2e-3 {
                        continue;
                    }
                    // Prefer the sharpest CW turn (largest CCW angle in (0, TAU)) from
                    // incoming_back so face-tracing hugs the interior on the left and
                    // separates kiss-vertex lobes cleanly.
                    let mut angle = incoming_back
                        .cross(cand.directions[0])
                        .atan2(incoming_back.dot(cand.directions[0]))
                        .rem_euclid(std::f64::consts::TAU);
                    if angle >= std::f64::consts::TAU - 1e-9 {
                        angle = 0.0;
                    }
                    let replace = match best_next {
                        None => true,
                        Some((_, best_angle, best_gap)) => {
                            angle > best_angle + 1e-6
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
        if is_degenerate_contour(edges) {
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

fn winding_at(
    index: &YIndex,
    edges: &[Edge],
    point: Point,
    crossings: &mut Vec<(f64, i32)>,
    budget: &mut PrepBudget,
) -> Option<i32> {
    let band = index.at(point.y);
    budget.charge(band.len().max(1))?;
    crossings.clear();
    for &idx in band {
        edges[usize::from(idx)].crossings(point.y, crossings);
    }
    Some(
        crossings
            .iter()
            .filter(|&&(cross_x, _)| cross_x <= point.x)
            .map(|&(_, change)| change)
            .sum(),
    )
}

/// Returns `Some(LeftInside)` if the glyph interior lies on the left of `edge`,
/// `Some(RightInside)` if it lies on the right, `Some(Hidden)` if both sides share
/// the same non-zero winding (hidden internal overlap edge or seam), and `None` if
/// the preprocessing work budget is exhausted.
fn classify_edge_visibility(
    index: &YIndex,
    raw_edges: &[Edge],
    edge: &Edge,
    crossings: &mut Vec<(f64, i32)>,
    budget: &mut PrepBudget,
) -> Option<EdgeVisibility> {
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
        let left_inside = winding_at(
            index,
            raw_edges,
            mid + left_normal * NORMAL_EPS,
            crossings,
            budget,
        )? != 0;
        let right_inside = winding_at(
            index,
            raw_edges,
            mid - left_normal * NORMAL_EPS,
            crossings,
            budget,
        )? != 0;
        match (left_inside, right_inside) {
            (true, false) => votes_left += 1,
            (false, true) => votes_right += 1,
            _ => {}
        }
    }
    Some(if votes_left >= 2 && votes_right == 0 {
        EdgeVisibility::LeftInside
    } else if votes_right >= 2 && votes_left == 0 {
        EdgeVisibility::RightInside
    } else {
        EdgeVisibility::Hidden
    })
}

fn push_split(splits: &mut Vec<f64>, t: f64, eps: f64, budget: &mut PrepBudget) -> bool {
    if t > eps && t < 1.0 - eps {
        if budget.record_split().is_none() {
            return false;
        }
        splits.push(t);
    }
    true
}

fn collect_intersections(
    a: &Edge,
    b: &Edge,
    adjacent: bool,
    split_eps: f64,
    (splits_a, splits_b): (&mut Vec<f64>, &mut Vec<f64>),
    quad_stack: &mut Vec<(f64, f64, f64, f64, u8)>,
    budget: &mut PrepBudget,
) -> bool {
    match (a.curve, b.curve) {
        (Curve::Line(a0, a1), Curve::Line(b0, b1)) => line_line_intersections(
            a0,
            a1,
            b0,
            b1,
            adjacent,
            split_eps,
            (splits_a, splits_b),
            budget,
        ),
        (Curve::Line(a0, a1), Curve::Quad(..)) => {
            line_quad_intersections(a0, a1, b, adjacent, split_eps, (splits_a, splits_b), budget)
        }
        (Curve::Quad(..), Curve::Line(b0, b1)) => {
            line_quad_intersections(b0, b1, a, adjacent, split_eps, (splits_b, splits_a), budget)
        }
        (Curve::Quad(..), Curve::Quad(..)) => quad_quad_intersections(
            a,
            b,
            adjacent,
            split_eps,
            (splits_a, splits_b),
            quad_stack,
            budget,
        ),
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
    (splits_a, splits_b): (&mut Vec<f64>, &mut Vec<f64>),
    budget: &mut PrepBudget,
) -> bool {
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
            if (!adjacent || u_inner || v_inner)
                && (u_inner || v_inner)
                && (!push_split(splits_a, u, split_eps, budget)
                    || !push_split(splits_b, v, split_eps, budget))
            {
                return false;
            }
        }
        return true;
    }
    // Collinear overlap check.
    let len_a2 = da.dot(da);
    let len_b2 = db.dot(db);
    if len_a2 <= 1e-12 || len_b2 <= 1e-12 {
        return true;
    }
    if (b0 - a0).cross(da).abs() > 1e-4 * len_a2.sqrt() {
        return true;
    }
    for p in [b0, b1] {
        let u = (p - a0).dot(da) / len_a2;
        if !push_split(splits_a, u, split_eps, budget) {
            return false;
        }
    }
    for p in [a0, a1] {
        let v = (p - b0).dot(db) / len_b2;
        if !push_split(splits_b, v, split_eps, budget) {
            return false;
        }
    }
    true
}

fn line_quad_intersections(
    a0: Point,
    a1: Point,
    quad: &Edge,
    adjacent: bool,
    split_eps: f64,
    (splits_line, splits_quad): (&mut Vec<f64>, &mut Vec<f64>),
    budget: &mut PrepBudget,
) -> bool {
    let da = a1 - a0;
    let len_a2 = da.dot(da);
    if len_a2 <= 1e-12 {
        return true;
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
        if (!adjacent || u_inner || t_inner)
            && (u_inner || t_inner)
            && (!push_split(splits_line, u, split_eps, budget)
                || !push_split(splits_quad, t, split_eps, budget))
        {
            return false;
        }
    }
    true
}

fn quad_quad_intersections(
    a: &Edge,
    b: &Edge,
    adjacent: bool,
    split_eps: f64,
    (splits_a, splits_b): (&mut Vec<f64>, &mut Vec<f64>),
    stack: &mut Vec<(f64, f64, f64, f64, u8)>,
    budget: &mut PrepBudget,
) -> bool {
    const MAX_DEPTH: u8 = 20;
    const MAX_STACK: usize = 256;
    const MAX_FOUND: usize = 8;
    let mut found = 0_usize;
    let mut found_pairs = [(0.0_f64, 0.0_f64); MAX_FOUND];
    stack.clear();
    stack.push((0.0_f64, 1.0_f64, 0.0_f64, 1.0_f64, 0_u8));
    while let Some((a0, a1, b0, b1, depth)) = stack.pop() {
        if budget.charge(1).is_none() {
            return false;
        }
        let (a_min, a_max) = curve_hull(a.curve.subsegment(a0, a1));
        let (b_min, b_max) = curve_hull(b.curve.subsegment(b0, b1));
        if !hull_overlaps(a_min, a_max, b_min, b_max, 1e-6) {
            continue;
        }
        if adjacent
            && ((a0 >= 1.0 - split_eps && b1 <= split_eps)
                || (a1 <= split_eps && b0 >= 1.0 - split_eps))
        {
            continue;
        }
        let a_span = (a_max.x - a_min.x).max(a_max.y - a_min.y);
        let b_span = (b_max.x - b_min.x).max(b_max.y - b_min.y);
        let converged = a_span <= 1e-4 && b_span <= 1e-4;
        if converged || depth >= MAX_DEPTH {
            if !converged && (a_span > 1e-3 || b_span > 1e-3) {
                // Overlapping coarse sub-boxes cannot exclude a real crossing: fail closed to EDT.
                return false;
            }
            let mut ta = a0.midpoint(a1);
            let mut tb = b0.midpoint(b1);
            let pad_a = (a1 - a0) * 0.25;
            let pad_b = (b1 - b0) * 0.25;
            let lo_a = (a0 - pad_a).max(0.0);
            let hi_a = (a1 + pad_a).min(1.0);
            let lo_b = (b0 - pad_b).max(0.0);
            let hi_b = (b1 + pad_b).min(1.0);
            for _ in 0..6 {
                let r = a.point_at(ta) - b.point_at(tb);
                if r.dot(r) <= 1e-16 {
                    break;
                }
                let da = a.linear + a.bend * (2.0 * ta);
                let db = b.linear + b.bend * (2.0 * tb);
                let det = da.cross(db);
                if det.abs() <= 1e-12 {
                    break;
                }
                let next_a = ta + db.cross(r) / det;
                let next_b = tb + da.cross(r) / det;
                if !(lo_a..=hi_a).contains(&next_a) || !(lo_b..=hi_b).contains(&next_b) {
                    break;
                }
                ta = next_a;
                tb = next_b;
            }
            let a_inner = ta > split_eps && ta < 1.0 - split_eps;
            let b_inner = tb > split_eps && tb < 1.0 - split_eps;
            if adjacent && !a_inner && !b_inner {
                continue;
            }
            let tol = if converged { 2e-4 } else { 2e-3 };
            if !points_close(a.point_at(ta), b.point_at(tb), tol) {
                if !converged {
                    return false;
                }
                continue;
            }
            let duplicate = found_pairs[..found]
                .iter()
                .any(|&(pa, pb)| (pa - ta).abs() < 5e-4 && (pb - tb).abs() < 5e-4);
            if !duplicate && (a_inner || b_inner) {
                if found == MAX_FOUND {
                    return false;
                }
                found_pairs[found] = (ta, tb);
                found += 1;
                if !push_split(splits_a, ta, split_eps, budget)
                    || !push_split(splits_b, tb, split_eps, budget)
                {
                    return false;
                }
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

fn sample(edges: &[Edge], indices: &[u16], point: Point, inside: bool, radius: f64) -> [f64; 4] {
    let mut nearest = [Distance::FAR; 3];
    let limit = radius * radius;
    for &idx in indices {
        let edge = &edges[usize::from(idx)];
        let bound = edge.lower_bound_squared(point);
        if bound > limit + 1e-12
            || nearest
                .iter()
                .zip(CHANNELS)
                .all(|(best, channel)| edge.color & channel == 0 || best.squared + 1e-12 < bound)
        {
            continue;
        }
        let candidate = edge.nearest(point);
        if candidate.squared <= limit {
            for (best, channel) in nearest.iter_mut().zip(CHANNELS) {
                if edge.color & channel != 0 {
                    best.take_closer(candidate);
                }
            }
        }
    }
    // Every visible edge covers at least two channels. A missing channel is
    // saturated on the winding side, never extrapolated from a distant tangent.
    let far = if inside { radius } else { -radius };
    let alpha = nearest
        .iter()
        .map(|d| d.squared)
        .fold(limit, f64::min)
        .sqrt();
    let [r, g, b] = nearest.map(|d| {
        if d.squared.is_finite() {
            d.pseudo_signed()
        } else {
            far
        }
    });
    [r, g, b, alpha.copysign(far)]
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
    let check_pair = |samples: &[[f64; 4]],
                      fix_mask: &mut [bool],
                      i: usize,
                      j: usize,
                      step: f64,
                      allow_smooth_flip: bool| {
        let p = samples[i];
        let q = samples[j];
        if (p[3] > 0.0) == (q[3] > 0.0) {
            let expected_inside = p[3] > 0.0;
            // Opposite-direction channel swaps between same-side neighbors can create a
            // false interior hairline or narrow-gap bridge even when each channel step is
            // under 1 texel, while a diagonal straddling a subpixel-shifted sharp corner
            // legitimately crosses the boundary unless all four cell corners share one sign
            // or a channel violates the 1-Lipschitz step bound.
            let threshold = step * 1.001;
            let mut has_pos = false;
            let mut has_neg = false;
            let mut has_jump = false;
            for c in 0..3 {
                let d = q[c] - p[c];
                if d > 0.05 {
                    has_pos = true;
                    if d > threshold {
                        has_jump = true;
                    }
                } else if d < -0.05 {
                    has_neg = true;
                    if d < -threshold {
                        has_jump = true;
                    }
                }
            }
            if !has_pos || !has_neg || (!allow_smooth_flip && !has_jump) {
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
                check_pair(samples, fix_mask, i, i + 1, 1.0, true);
            }
            if y + 1 < height {
                let down = (y + 1) * width + x;
                check_pair(samples, fix_mask, i, down, 1.0, true);
                if x + 1 < width {
                    let c00 = samples[i];
                    let c10 = samples[i + 1];
                    let c01 = samples[down];
                    let c11 = samples[down + 1];
                    let expected_inside = c00[3] > 0.0;
                    let all_same_side = [c10, c01, c11]
                        .iter()
                        .all(|c| (c[3] > 0.0) == expected_inside);
                    check_pair(samples, fix_mask, i, down + 1, diag, all_same_side);
                    // Also check interior bilinear samples of a 2x2 cell when all four corners
                    // lie strictly on the same true side, catching 3-way channel pinholes that
                    // survive pairwise edge checks.
                    if all_same_side {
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
                    let expected_inside = samples[i][3] > 0.0;
                    let all_same_side = [samples[i - 1], samples[down], samples[down - 1]]
                        .iter()
                        .all(|c| (c[3] > 0.0) == expected_inside);
                    check_pair(samples, fix_mask, i, down - 1, diag, all_same_side);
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

    mod acceleration;

    const SPREAD: u32 = 6;
    const FONT: &[u8] = font_test_data::TINOS_SUBSET;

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
        rasterizer.prepare(&smooth, Transform::IDENTITY).unwrap();
        assert!(rasterizer.edges.iter().all(|edge| edge.color == WHITE));

        let mut teardrop = OutlinePath::default();
        teardrop.move_to(0.0, 0.0);
        teardrop.quad_to(6.0, 3.0, 0.0, 8.0);
        teardrop.quad_to(-6.0, 13.0, 0.0, 0.0);
        teardrop.close();
        rasterizer.prepare(&teardrop, Transform::IDENTITY).unwrap();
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
            for ch in ['A', 'B', 'a', 'b'] {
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
        let plain = variant('A');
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
                .is_err()
        );

        let mut path = OutlinePath::default();
        for _ in 0..=MAX_CONTOURS {
            contour(&mut path, &[(0.0, 0.0), (2.0, 0.0), (0.0, 2.0)]);
        }
        assert!(
            mtsdf
                .render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
                .is_err()
        );

        let mut path = OutlinePath::default();
        contour(
            &mut path,
            &[(0.0, 0.0), (450.0, 1.0), (440.0, 450.0), (2.0, 440.0)],
        );
        contour(&mut path, &[(1.0, 1.0), (4.0, 1.0), (4.0, 4.0), (1.0, 4.0)]);
        // Most of this large tile is empty. Charging all eight edges per pixel used
        // to exhaust the budget even though the local candidate lists are small.
        mtsdf
            .render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
            .unwrap();
        let mut dense = OutlinePath::default();
        for k in 0..4 {
            let y = 10.0 * k as f32;
            contour(
                &mut dense,
                &[
                    (0.0, y),
                    (450.0, 450.0 + y),
                    (450.0, 454.0 + y),
                    (0.0, y + 4.0),
                ],
            );
        }
        assert_eq!(
            mtsdf.render(&dense, Transform::IDENTITY, SPREAD, 512, &mut image),
            Err(Reason::SampleBudget)
        );
        assert!(image.data.is_empty());

        let mut path = OutlinePath::default();
        contour(&mut path, &[(0.0, 0.0), (4.0, 4.0), (8.0, 8.0)]);
        assert!(
            mtsdf
                .render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
                .is_err()
        );
    }

    #[test]
    fn overlapping_strokes_exceeding_preprocessing_budget_fall_back_cleanly() {
        let mut image = RasterImage::new();
        let mut mtsdf = Rasterizer::default();

        // Woven bars stay below the raw path and split limits, but exhaust
        // preparation work while resolving the large set of visible fragments.
        let mut prep_heavy = OutlinePath::default();
        for index in 0..14 {
            let offset = 1.0 + index as f32 * 2.0;
            contour(
                &mut prep_heavy,
                &[
                    (0.0, offset),
                    (30.0, offset),
                    (30.0, offset + 0.8),
                    (0.0, offset + 0.8),
                ],
            );
            contour(
                &mut prep_heavy,
                &[
                    (offset, 0.0),
                    (offset + 0.8, 0.0),
                    (offset + 0.8, 30.0),
                    (offset, 30.0),
                ],
            );
        }
        assert_eq!(
            mtsdf.render(&prep_heavy, Transform::IDENTITY, SPREAD, 512, &mut image),
            Err(Reason::PrepBudget)
        );
        assert!(image.data.is_empty());

        // 24x24 woven bars exceed MAX_TOTAL_SPLITS during pairwise intersection collection.
        let mut split_heavy = OutlinePath::default();
        for index in 0..24 {
            let offset = 0.5 + index as f32 * 1.2;
            contour(
                &mut split_heavy,
                &[
                    (0.0, offset),
                    (30.0, offset),
                    (30.0, offset + 0.5),
                    (0.0, offset + 0.5),
                ],
            );
            contour(
                &mut split_heavy,
                &[
                    (offset, 0.0),
                    (offset + 0.5, 0.0),
                    (offset + 0.5, 30.0),
                    (offset, 30.0),
                ],
            );
        }
        assert!(
            mtsdf
                .render(&split_heavy, Transform::IDENTITY, SPREAD, 512, &mut image)
                .is_err()
        );
        assert!(image.data.is_empty());
    }

    fn overlapping_lenses() -> OutlinePath {
        let mut curved = OutlinePath::default();
        curved.move_to(2.0, 10.0);
        curved.quad_to(12.0, 0.0, 22.0, 10.0);
        curved.quad_to(12.0, 20.0, 2.0, 10.0);
        curved.close();
        curved.move_to(12.3, 10.0);
        curved.quad_to(22.3, 0.0, 32.3, 10.0);
        curved.quad_to(22.3, 20.0, 12.3, 10.0);
        curved.close();

        curved
    }

    #[test]
    fn quadratic_collinear_and_curved_overlaps_resolve_cleanly() {
        let quad_square = |path: &mut OutlinePath, lo: f32, hi: f32| {
            let mid = 0.5 * (lo + hi);
            path.move_to(lo, lo);
            path.quad_to(mid, lo, hi, lo);
            path.quad_to(hi, mid, hi, hi);
            path.quad_to(mid, hi, lo, hi);
            path.quad_to(lo, mid, lo, lo);
            path.close();
        };

        // Audit counterexample: [0.5, 20.5]^2 and [16.5, 36.5]^2 expressed as mid-control quads.
        let mut squares = OutlinePath::default();
        quad_square(&mut squares, 0.5, 20.5);
        quad_square(&mut squares, 16.5, 36.5);
        let mut rasterizer = Rasterizer::default();
        rasterizer.prepare(&squares, Transform::IDENTITY).unwrap();
        assert!(
            rasterizer
                .raw_edges
                .iter()
                .all(|edge| matches!(edge.curve, Curve::Line(..))),
            "collinear degenerate quads must normalize to lines"
        );
        let square_img = render(&squares);
        let hidden_seam = bilinear(&square_img, 20.5, 18.5);
        assert!(
            hidden_seam[3] > 140.0 && median(hidden_seam) > 140.0,
            "hidden overlap seam at (20.5, 18.5) must stay solid: {hidden_seam:?}"
        );
        let outer_corner = bilinear(&square_img, 0.5, 0.5);
        assert!(
            (median(outer_corner) - 128.0).abs() <= 1.5,
            "sharp corner reconstruction degraded: {outer_corner:?}"
        );
        let outside = bilinear(&square_img, 25.0, 10.0);
        assert!(outside[3] < 128.0 && median(outside) < 128.0, "{outside:?}");

        // Genuine non-collinear curved overlapping quadratic lenses with non-dyadic crossings.
        let curved = overlapping_lenses();
        rasterizer.prepare(&curved, Transform::IDENTITY).unwrap();
        assert!(
            rasterizer
                .raw_edges
                .iter()
                .all(|edge| matches!(edge.curve, Curve::Quad(..)))
        );
        let curved_img = render(&curved);
        for ((x, y), inside) in [
            ((17.0, 10.0), true),
            ((20.0, 8.2), true),
            ((14.3, 11.8), true),
            ((17.15, 4.0), false),
            ((17.15, 16.0), false),
        ] {
            let texel = bilinear(&curved_img, x, y);
            assert_eq!(
                (texel[3] > 128.0, median(texel) > 128.0),
                (inside, inside),
                "curved overlap at ({x}, {y}): {texel:?}"
            );
        }
    }

    #[test]
    fn zero_algebraic_area_bowtie_preserves_both_lobes_alongside_square() {
        let mut path = OutlinePath::default();
        contour(&mut path, &[(0.0, 0.0), (8.0, 8.0), (0.0, 8.0), (8.0, 0.0)]);
        contour(
            &mut path,
            &[(12.0, 0.0), (20.0, 0.0), (20.0, 8.0), (12.0, 8.0)],
        );
        let image = render(&path);
        for ((x, y), inside) in [
            ((4.0, 1.5), true),
            ((4.0, 6.5), true),
            ((1.0, 4.0), false),
            ((7.0, 4.0), false),
            ((16.0, 4.0), true),
        ] {
            let texel = bilinear(&image, x, y);
            assert_eq!(
                (texel[3] > 128.0, median(texel) > 128.0),
                (inside, inside),
                "bowtie+square at ({x}, {y}): {texel:?}"
            );
        }

        let mut solo = OutlinePath::default();
        contour(&mut solo, &[(0.0, 0.0), (8.0, 8.0), (0.0, 8.0), (8.0, 0.0)]);
        let solo_image = render(&solo);
        for (x, y) in [(4.0, 1.5), (4.0, 6.5)] {
            let texel = bilinear(&solo_image, x, y);
            assert!(
                texel[3] > 128.0 && median(texel) > 128.0,
                "solo bowtie lobe at ({x}, {y}): {texel:?}"
            );
        }
    }

    #[test]
    fn subpixel_shifted_convex_and_concave_sharp_corners_survive_error_correction() {
        for shift in [0.25_f32, 0.75_f32] {
            let s = f64::from(shift);
            let mut square = OutlinePath::default();
            contour(
                &mut square,
                &[
                    (shift, shift),
                    (8.0 + shift, shift),
                    (8.0 + shift, 8.0 + shift),
                    (shift, 8.0 + shift),
                ],
            );
            let square_img = render(&square);
            for (cx, cy) in [(s, s), (8.0 + s, s), (8.0 + s, 8.0 + s), (s, 8.0 + s)] {
                let corner = bilinear(&square_img, cx, cy);
                let rgb_error = (median(corner) - 128.0).abs();
                let alpha_error = (corner[3] - 128.0).abs();
                assert!(
                    rgb_error <= 1.5 && alpha_error > rgb_error + 2.0,
                    "convex shift={shift} corner=({cx}, {cy}): {corner:?}"
                );
            }

            let mut l_shape = OutlinePath::default();
            contour(
                &mut l_shape,
                &[
                    (shift, shift),
                    (10.0 + shift, shift),
                    (10.0 + shift, 4.0 + shift),
                    (4.0 + shift, 4.0 + shift),
                    (4.0 + shift, 10.0 + shift),
                    (shift, 10.0 + shift),
                ],
            );
            let l_img = render(&l_shape);
            let concave = bilinear(&l_img, 4.0 + s, 4.0 + s);
            let rgb_error = (median(concave) - 128.0).abs();
            let alpha_error = (concave[3] - 128.0).abs();
            assert!(
                rgb_error <= 1.5 && alpha_error > rgb_error + 1.5,
                "concave shift={shift}: {concave:?}"
            );
        }
    }
}
