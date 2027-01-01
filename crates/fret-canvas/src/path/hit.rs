use std::{f64::consts::TAU, ops::ControlFlow};

use super::super::geometry::{
    Point, Wide, distance, distance_sq, finite, lerp, narrow, normal, on_segment, project, sub,
    tolerance_or_default, wide,
};
use super::{Bezier, Curve, Span, VectorPath, WideEdge};

/// Closest point on a tested centerline within the caller's distance threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathHit {
    point: Point,
    distance: f32,
    t: f32,
    arc_length: f64,
    subpath_index: usize,
    segment_index: usize,
}

impl PathHit {
    /// Creates a hit on a path segment.
    pub const fn new(
        point: Point,
        distance: f32,
        t: f32,
        arc_length: f64,
        subpath_index: usize,
        segment_index: usize,
    ) -> Self {
        Self {
            point,
            distance,
            t,
            arc_length,
            subpath_index,
            segment_index,
        }
    }

    /// Picked point in path coordinates.
    pub const fn point(&self) -> Point {
        self.point
    }

    /// Euclidean distance to the query in the same units as the path.
    pub const fn distance(&self) -> f32 {
        self.distance
    }

    /// Local parameter on the original segment.
    pub const fn t(&self) -> f32 {
        self.t
    }

    /// Approximate length from the beginning of the path to the picked point.
    pub const fn arc_length(&self) -> f64 {
        self.arc_length
    }

    /// Zero-based subpath containing the point.
    pub const fn subpath_index(&self) -> usize {
        self.subpath_index
    }

    /// Zero-based segment within that subpath.
    pub const fn segment_index(&self) -> usize {
        self.segment_index
    }
}

/// Position and frame evaluated at one point on a cubic Bézier curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSample {
    /// Point on the curve in path coordinates.
    pub point: Point,
    /// Unit direction of travel, or zero for a constant curve.
    pub tangent: Point,
    /// Perpendicular unit direction, or zero for a constant curve.
    pub normal: Point,
    /// Parameter in the inclusive range from zero to one.
    pub t: f32,
    /// Approximate length measured from the start of the curve.
    pub arc_length: f64,
}

/// Finds the nearest point on the polyline, including a closing edge when requested.
/// Degenerate edges remain pickable as points. Edges incident to non-finite points are skipped.
pub fn hit_test_polyline(
    points: &[Point],
    closed: bool,
    query: Point,
    max_distance: f32,
) -> Option<PathHit> {
    let mut nearest = Nearest::new(query, max_distance)?;
    let first = *points.first()?;
    let last = *points.last()?;
    let closing = (closed || points.len() == 1).then_some([last, first]);
    let mut arc = 0.0;
    for (index, points) in points
        .windows(2)
        .map(|pair| [pair[0], pair[1]])
        .chain(closing)
        .enumerate()
    {
        if points.into_iter().all(finite) {
            let points = points.map(wide);
            let next = arc + distance(points[0], points[1]);
            nearest.visit(
                WideEdge {
                    points,
                    t: [0.0, 1.0],
                    arc_length: [arc, next],
                    subpath_index: 0,
                    segment_index: index,
                },
                Span::Line,
            );
            arc = next;
        }
    }
    nearest.hit
}

/// Refines candidate chords against the original cubic, including near the distance threshold.
pub fn hit_test_cubic(
    cubic: [Point; 4],
    query: Point,
    tolerance: f32,
    max_distance: f32,
) -> Option<PathHit> {
    let curve = Bezier::cubic(cubic)?;
    let mut nearest = Nearest::new(query, max_distance)?;
    if curve.bounds().distance_sq(nearest.query) > nearest.best_sq {
        return None;
    }
    let mut arc = 0.0;
    Curve::Bezier(curve).flatten(tolerance, |points, range, span| {
        let next = arc + distance(points[0], points[1]);
        nearest.visit(
            WideEdge {
                points,
                t: range,
                arc_length: [arc, next],
                subpath_index: 0,
                segment_index: 0,
            },
            span,
        );
        arc = next;
    });
    nearest.hit
}

/// Finds the nearest point on a multi-subpath centerline within `max_distance`.
/// Both the distance threshold and chord tolerance use path coordinates.
pub fn hit_test_path(
    path: &VectorPath,
    query: Point,
    tolerance: f32,
    max_distance: f32,
) -> Option<PathHit> {
    let mut nearest = Nearest::new(query, max_distance)?;
    if path.control_bounds()?.distance_sq(nearest.query) > nearest.best_sq {
        return None;
    }
    path.visit(tolerance, |edge, span| nearest.visit(edge, span));
    nearest.hit
}

struct Nearest {
    query: Wide,
    best_sq: f64,
    hit: Option<PathHit>,
}

impl Nearest {
    fn new(query: Point, max_distance: f32) -> Option<Self> {
        (finite(query) && max_distance.is_finite() && max_distance >= 0.0).then(|| Self {
            query: wide(query),
            best_sq: f64::from(max_distance).powi(2),
            hit: None,
        })
    }

    fn visit(&mut self, edge: WideEdge, span: Span) {
        match span {
            Span::Line => {
                let ends = edge.points;
                let fraction = project(ends, self.query);
                self.consider(edge, self.chord_point(ends, fraction), fraction);
            }
            Span::Bezier(curve) => self.refine(edge, curve, [0.0, 1.0], 16),
            Span::Arc(arc) => {
                let delta = sub(self.query, arc.center);
                let angle = delta[1].atan2(delta[0]);
                let fraction =
                    ((angle - arc.start) * arc.sweep.signum()).rem_euclid(TAU) / arc.sweep.abs();
                let [start, end] = edge.t;
                self.consider(edge, arc.point(start), 0.0);
                self.consider(edge, arc.point(end), 1.0);
                if (start..=end).contains(&fraction) {
                    self.consider(
                        edge,
                        arc.point(fraction),
                        (fraction - start) / (end - start),
                    );
                }
            }
        }
    }

    fn refine(&mut self, edge: WideEdge, curve: Bezier, range: [f64; 2], depth: u8) {
        if curve.bounds().distance_sq(self.query) > self.best_sq {
            return;
        }
        let ends = curve.ends();
        let chord_fraction = project(ends, self.query);
        let chord_point = self.chord_point(ends, chord_fraction);
        let chord_distance = distance(self.query, chord_point);
        let error = curve.chord_error_sq().sqrt();
        if (chord_distance - error).max(0.0).powi(2) > self.best_sq {
            return;
        }
        if error == 0.0 {
            let parameter = curve.parameter_at_chord_fraction(chord_fraction);
            self.consider(edge, chord_point, interpolate(range, parameter));
            return;
        }
        let parameter = if depth == 0 || error <= 1e-7 {
            curve.parameter_at_chord_fraction(chord_fraction)
        } else {
            chord_fraction
        };
        self.consider(edge, ends[0], range[0]);
        self.consider(edge, ends[1], range[1]);
        self.consider(edge, curve.point(parameter), interpolate(range, parameter));
        if depth == 0 || error <= 1e-7 || self.best_sq == 0.0 {
            return;
        }
        let [left, right] = curve.split(0.5);
        let middle = range[0].midpoint(range[1]);
        if chord_fraction <= 0.5 {
            self.refine(edge, left, [range[0], middle], depth - 1);
            self.refine(edge, right, [middle, range[1]], depth - 1);
        } else {
            self.refine(edge, right, [middle, range[1]], depth - 1);
            self.refine(edge, left, [range[0], middle], depth - 1);
        }
    }

    fn chord_point(&self, ends: [Wide; 2], fraction: f64) -> Wide {
        if on_segment(ends, self.query) {
            self.query
        } else {
            lerp(ends[0], ends[1], fraction)
        }
    }

    fn consider(&mut self, edge: WideEdge, point: Wide, parameter: f64) {
        let squared = distance_sq(point, self.query);
        if squared > self.best_sq || (squared == self.best_sq && self.hit.is_some()) {
            return;
        }
        self.best_sq = squared;
        let chord_fraction = project(edge.points, point);
        self.hit = Some(PathHit {
            point: narrow(point),
            distance: squared.sqrt() as f32,
            t: interpolate(edge.t, parameter) as f32,
            arc_length: interpolate(edge.arc_length, chord_fraction),
            subpath_index: edge.subpath_index,
            segment_index: edge.segment_index,
        });
    }
}

/// Samples the exact cubic at `t`, with arc length from the default flattening tolerance.
/// A constant curve has a zero tangent and normal. Non-finite controls return a zero sample.
pub fn sample_cubic_at_t(cubic: [Point; 4], t: f32) -> PathSample {
    let Some(curve) = Bezier::cubic(cubic) else {
        return empty_sample();
    };
    let parameter = fraction(t);
    let point = curve.point(parameter);
    let mut arc_length = 0.0;
    let _ = curve.try_flatten(tolerance_or_default(0.0), |leaf, range| {
        let ends = leaf.ends();
        let length = distance(ends[0], ends[1]);
        if parameter <= range[1] {
            let ratio = if parameter == range[1] {
                1.0
            } else {
                project(ends, point)
            };
            arc_length += length * ratio;
            return ControlFlow::Break(());
        }
        arc_length += length;
        ControlFlow::Continue(())
    });
    sample(curve, parameter, arc_length)
}

/// Maps a fraction of the flattened centerline length back to the exact cubic. Reducing
/// tolerance improves the length estimate. A flat cubic still uses its actual parameterization.
pub fn sample_cubic_at_arc_fraction(cubic: [Point; 4], amount: f32, tolerance: f32) -> PathSample {
    let Some(curve) = Bezier::cubic(cubic) else {
        return empty_sample();
    };
    let tolerance = tolerance_or_default(tolerance);
    let mut total = 0.0;
    let length = |leaf: Bezier| {
        let [start, end] = leaf.ends();
        distance(start, end)
    };
    curve.flatten(tolerance, |leaf, _| total += length(leaf));
    let amount = fraction(amount);
    let target = total * amount;
    if amount == 0.0 || amount == 1.0 || total == 0.0 {
        return sample(curve, amount, target);
    }
    let parameter = parameter_at_length(curve, tolerance, target, length);
    sample(curve, parameter, target)
}

fn parameter_at_length(
    curve: Bezier,
    tolerance: f64,
    target: f64,
    mut length: impl FnMut(Bezier) -> f64,
) -> f64 {
    let mut arc = 0.0;
    let parameter = curve.try_flatten(tolerance, |leaf, range| {
        let span_length = length(leaf);
        if span_length > 0.0 && arc + span_length >= target {
            let local =
                leaf.parameter_at_chord_fraction(((target - arc) / span_length).clamp(0.0, 1.0));
            return ControlFlow::Break(interpolate(range, local));
        }
        arc += span_length;
        ControlFlow::Continue(())
    });
    parameter.break_value().unwrap_or(1.0)
}

fn sample(curve: Bezier, parameter: f64, arc_length: f64) -> PathSample {
    let tangent = curve.tangent(parameter);
    PathSample {
        point: narrow(curve.point(parameter)),
        tangent: narrow(tangent),
        normal: narrow(normal(tangent)),
        t: parameter as f32,
        arc_length,
    }
}

fn empty_sample() -> PathSample {
    PathSample {
        point: [0.0; 2],
        tangent: [0.0; 2],
        normal: [0.0; 2],
        t: 0.0,
        arc_length: 0.0,
    }
}

fn fraction(value: f32) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        f64::from(value.clamp(0.0, 1.0))
    }
}

fn interpolate([start, end]: [f64; 2], fraction: f64) -> f64 {
    start * (1.0 - fraction) + end * fraction
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_lookup_stops_in_the_first_leaf_for_a_near_start_target() {
        let curve = Bezier::cubic([[0., 0.], [0., 64.], [64., 64.], [64., 0.]]).unwrap();
        let mut visits = 0;
        let t = parameter_at_length(curve, 1e-12, 0.01, |leaf| {
            visits += 1;
            let [a, b] = leaf.ends();
            distance(a, b)
        });
        assert!(t > 0.0 && t < 1.0 / 4096.0);
        assert_eq!(visits, 1);
    }
}
