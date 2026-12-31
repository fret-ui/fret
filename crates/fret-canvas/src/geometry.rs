use fret_render::Rect;

pub(super) type Point = [f32; 2];
pub(super) type Wide = [f64; 2];

pub(super) fn wide(point: Point) -> Wide {
    point.map(f64::from)
}

pub(super) fn narrow(point: Wide) -> Point {
    point.map(|coord| coord as f32)
}

pub(super) fn finite(point: Point) -> bool {
    point.into_iter().all(f32::is_finite)
}

pub(super) fn sub(left: Wide, right: Wide) -> Wide {
    [left[0] - right[0], left[1] - right[1]]
}

pub(super) fn offset(point: Wide, direction: Wide, distance: f64) -> Wide {
    [
        point[0] + direction[0] * distance,
        point[1] + direction[1] * distance,
    ]
}

pub(super) fn lerp(start: Wide, end: Wide, fraction: f64) -> Wide {
    std::array::from_fn(|axis| start[axis] * (1.0 - fraction) + end[axis] * fraction)
}

pub(super) fn cubic_point([start, first, second, end]: [Wide; 4], fraction: f64) -> Wide {
    let left = lerp(start, first, fraction);
    let middle = lerp(first, second, fraction);
    let right = lerp(second, end, fraction);
    lerp(
        lerp(left, middle, fraction),
        lerp(middle, right, fraction),
        fraction,
    )
}

/// Tight centerline bounds for finite, widened cubic controls. Only interior
/// stationary points can extend the box formed by the two endpoints.
pub(super) fn cubic_tight_bounds(points: [Wide; 4]) -> Option<Bounds> {
    if !points.into_iter().flatten().all(f64::is_finite) {
        return None;
    }
    let [start, first, second, end] = points;
    let mut bounds = Bounds::points([start, end])?;
    // A root next to the far endpoint can round to exactly 1. Solve in both
    // directions so its small parameter is computed directly, never as 1 - t.
    for controls in [points, [end, second, first, start]] {
        if include_extrema(controls, &mut bounds).is_none() {
            return Bounds::points(points);
        }
    }
    Some(bounds)
}

fn include_extrema(points: [Wide; 4], bounds: &mut Bounds) -> Option<()> {
    let [start, first, second, end] = points;
    for axis in 0..2 {
        // A stationary endpoint on an already bounded axis must not force a
        // control-hull fallback on the other axis.
        let extent = start[axis].min(end[axis])..=start[axis].max(end[axis]);
        if extent.contains(&first[axis]) && extent.contains(&second[axis]) {
            continue;
        }
        // Form the derivative / 3 from differences to cancel translations first.
        let c = first[axis] - start[axis];
        let middle = second[axis] - first[axis];
        let last = end[axis] - second[axis];
        let b = 2.0 * (middle - c);
        let a = (last - middle) - (middle - c);
        let mut include = |t: f64| {
            if !t.is_finite() {
                return None;
            }
            // Overlap the two passes around the midpoint to tolerate root rounding.
            if t > 0.0 && t <= 0.75 {
                let point = cubic_point(points, t);
                if !point.into_iter().all(f64::is_finite) {
                    return None;
                }
                // If cancellation could cost even f32 precision at the extremum,
                // retain the hull instead of relying on the computed coordinate.
                let magnitude = cubic_point(points.map(|p| p.map(f64::abs)), t)[axis];
                if 16.0 * f64::EPSILON * magnitude
                    > f64::from(f32::EPSILON) * point[axis].abs().max(1.0)
                {
                    return None;
                }
                bounds.include(point);
            }
            Some(())
        };
        if a == 0.0 {
            if b != 0.0 {
                include(-c / b)?;
            }
            continue;
        }
        let product = 4.0 * a * c;
        let discriminant = b.mul_add(b, -product);
        // A nearly cancelled discriminant cannot reliably separate the roots.
        if !discriminant.is_finite()
            || (product > 0.0 && discriminant.abs() <= 8.0 * f64::EPSILON * (b * b + product))
        {
            return None;
        }
        if discriminant >= 0.0 {
            let q = -0.5 * (b + discriminant.sqrt().copysign(b));
            include(q / a)?;
            if q != 0.0 {
                include(c / q)?;
            }
        }
    }
    Some(())
}

pub(super) fn dot(left: Wide, right: Wide) -> f64 {
    left[0] * right[0] + left[1] * right[1]
}

pub(super) fn cross(left: Wide, right: Wide) -> f64 {
    left[0] * right[1] - left[1] * right[0]
}

pub(super) fn normal(direction: Wide) -> Wide {
    [-direction[1], direction[0]]
}

pub(super) fn unit(direction: Wide) -> Option<Wide> {
    let length = direction[0].hypot(direction[1]);
    (length.is_finite() && length > 0.0).then(|| direction.map(|coord| coord / length))
}

pub(super) fn distance(start: Wide, end: Wide) -> f64 {
    let [dx, dy] = sub(end, start);
    dx.hypot(dy)
}

pub(super) fn distance_sq(start: Wide, end: Wide) -> f64 {
    let delta = sub(end, start);
    dot(delta, delta)
}

pub(super) fn project([start, end]: [Wide; 2], query: Wide) -> f64 {
    let delta = sub(end, start);
    let length_sq = dot(delta, delta);
    if length_sq == 0.0 {
        0.0
    } else {
        (dot(sub(query, start), delta) / length_sq).clamp(0.0, 1.0)
    }
}

pub(super) fn on_segment([start, end]: [Wide; 2], point: Wide) -> bool {
    cross(sub(end, start), sub(point, start)) == 0.0
        && (0..2).all(|axis| {
            (start[axis].min(end[axis])..=start[axis].max(end[axis])).contains(&point[axis])
        })
}

pub(super) fn tolerance_or_default(tolerance: f32) -> f64 {
    if tolerance.is_finite() && tolerance > 0.0 {
        f64::from(tolerance)
    } else {
        0.25
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Bounds {
    pub min: Wide,
    pub max: Wide,
}

impl Bounds {
    pub fn points(points: impl IntoIterator<Item = Wide>) -> Option<Self> {
        let mut points = points.into_iter();
        let first = points.next()?;
        let mut bounds = Self {
            min: first,
            max: first,
        };
        for point in points {
            bounds.include(point);
        }
        Some(bounds)
    }

    pub fn from_rect(rect: Rect) -> Option<Self> {
        let min = wide([rect.x, rect.y]);
        let extent = wide([rect.width, rect.height]);
        (extent
            .into_iter()
            .all(|size| size.is_finite() && size >= 0.0)
            && min.into_iter().all(f64::is_finite))
        .then(|| Self {
            min,
            max: offset(min, extent, 1.0),
        })
    }

    pub fn include(&mut self, point: Wide) {
        for (axis, value) in point.into_iter().enumerate() {
            self.min[axis] = self.min[axis].min(value);
            self.max[axis] = self.max[axis].max(value);
        }
    }

    pub fn include_in(self, bounds: &mut Option<Self>) {
        if let Some(bounds) = bounds {
            bounds.include(self.min);
            bounds.include(self.max);
        } else {
            *bounds = Some(self);
        }
    }

    pub fn expanded(self, padding: f64) -> Self {
        Self {
            min: self.min.map(|coord| coord - padding),
            max: self.max.map(|coord| coord + padding),
        }
    }

    pub fn contains(self, point: Wide) -> bool {
        (0..2).all(|axis| self.min[axis] <= point[axis] && point[axis] <= self.max[axis])
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        self.overlaps(other).then(|| Self {
            min: std::array::from_fn(|i| self.min[i].max(other.min[i])),
            max: std::array::from_fn(|i| self.max[i].min(other.max[i])),
        })
    }

    pub fn overlaps(self, other: Self) -> bool {
        (0..2).all(|axis| self.min[axis] <= other.max[axis] && other.min[axis] <= self.max[axis])
    }

    pub fn distance_sq(self, point: Wide) -> f64 {
        let nearest = std::array::from_fn(|axis| point[axis].clamp(self.min[axis], self.max[axis]));
        distance_sq(nearest, point)
    }

    pub fn clip_line(self, [start, end]: [Wide; 2]) -> Option<[f64; 2]> {
        let delta = sub(end, start);
        let (mut enter, mut exit) = (0.0_f64, 1.0_f64);
        for axis in 0..2 {
            if delta[axis] == 0.0 {
                if !(self.min[axis]..=self.max[axis]).contains(&start[axis]) {
                    return None;
                }
            } else {
                let first = (self.min[axis] - start[axis]) / delta[axis];
                let second = (self.max[axis] - start[axis]) / delta[axis];
                enter = enter.max(first.min(second));
                exit = exit.min(first.max(second));
                if enter > exit {
                    return None;
                }
            }
        }
        Some([enter, exit])
    }

    pub fn rect(self) -> Option<Rect> {
        let (x, width) = rect_axis(self.min[0], self.max[0])?;
        let (y, height) = rect_axis(self.min[1], self.max[1])?;
        Some(Rect::new(x, y, width, height))
    }
}

pub(super) fn rect_axis(min: f64, max: f64) -> Option<(f32, f32)> {
    let (mut start, mut end) = (min as f32, max as f32);
    if !start.is_finite() || !end.is_finite() {
        return None;
    }
    if f64::from(start) > min {
        start = start.next_down();
    }
    if f64::from(end) < max {
        end = end.next_up();
    }
    let mut span = end - start;
    if start + span < end || f64::from(start) + f64::from(span) < max {
        span = span.next_up();
    }
    (start + span).is_finite().then_some((start, span))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_cubic_finds_an_extremum_closer_than_one_ulp_to_the_end() {
        let points = [-10.0, -1e36, 1e19, -10.0].map(|x| [x, 0.0]);
        let mut reversed = points;
        reversed.reverse();
        let bounds = cubic_tight_bounds(points).unwrap();
        assert_eq!(bounds, cubic_tight_bounds(reversed).unwrap());
        assert!((bounds.max[0] - 65.0).abs() < 1e-10, "{bounds:?}");
        assert!(bounds.contains(cubic_point(reversed, 5e-18)));
    }

    #[test]
    fn a_stationary_axis_does_not_loosen_the_other_axis() {
        let points = [[0., 0.], [1., 4.], [1., 4.], [1., 0.]];
        assert_eq!(cubic_tight_bounds(points).unwrap().max, [1., 3.]);
    }

    #[test]
    fn ill_conditioned_extrema_use_the_finite_control_hull() {
        for controls in [[-1.0, f64::MAX, -f64::MAX, 1.0], [-3e30, 1e30, 1e30, -3e30]] {
            let points = controls.map(|x| [x, 0.0]);
            assert_eq!(cubic_tight_bounds(points), Bounds::points(points));
        }
    }
}
