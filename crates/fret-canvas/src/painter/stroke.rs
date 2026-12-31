use std::collections::HashSet;

use fret_render::{Icon, IconMaskIdentity, IconPath, IconStyle};

use super::{
    Point, Stroke,
    geometry::{Segment, turn},
    write_contour,
};
use crate::geometry::{Bounds, wide};

const MAX_UNION_WORK: usize = 1_048_576;
const MAX_UNION_EVENTS: usize = 65_536;
const MAX_UNION_TRIANGLES: usize = 65_536;
// Each contour has at most four edges. Zeno accumulates signed 24.8 coverage and
// area in i32, so bound the total contribution before combining the masks.
const MASK_CONTOURS_PER_PATH: usize = 1024;

#[derive(Debug, Default)]
pub(super) struct StrokeUnion {
    segments: Vec<Option<Segment>>,
    edges: Vec<Edge>,
    events: Vec<f64>,
    active: Vec<Edge>,
    triangles: Vec<[Point; 3]>,
}

impl StrokeUnion {
    pub(super) fn trim_idle(&mut self) {
        trim(&mut self.segments, 128);
        trim(&mut self.edges, 256);
        trim(&mut self.events, 512);
        trim(&mut self.active, 256);
        trim(&mut self.triangles, 512);
    }

    pub(super) fn joined_triangles(
        &mut self,
        points: &[Point],
        stroke: Stroke,
        closed: bool,
    ) -> Option<&[[Point; 3]]> {
        let Self {
            segments,
            edges,
            events,
            active,
            triangles,
        } = self;
        segments.clear();
        edges.clear();
        segments.extend(
            points
                .windows(2)
                .map(|pair| Segment::new(pair[0], pair[1], stroke)),
        );
        if closed {
            segments.push(Segment::new(points[points.len() - 1], points[0], stroke));
        }

        visit_runs(segments, points, stroke, closed, |corners| {
            add_contour(edges, corners)
        });
        visit_joins(segments, points, closed, |contour| {
            add_contour(edges, contour)
        });
        tessellate_union(edges, events, active, triangles)?;
        Some(triangles)
    }

    /// Builds a mask from bounded nonzero fills when the stroke union exceeds its budget.
    pub(super) fn fallback_mask(
        &self,
        points: &[Point],
        stroke: Stroke,
        closed: bool,
        previous: Option<IconMaskIdentity>,
    ) -> Option<Icon> {
        let mut bounds = None;
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        let mut data = String::new();
        let mut write = |contour: &[Point]| {
            // The contours are convex. Their vertex sets also identify reversed segments.
            let mut key = [[u32::MAX; 2]; 4];
            for (vertex, point) in key.iter_mut().zip(contour) {
                *vertex = point.map(|value| if value == 0.0 { 0 } else { value.to_bits() });
            }
            key.sort_unstable();
            if seen.insert(key) {
                if let Some(extent) = Bounds::points(contour.iter().copied().map(wide)) {
                    extent.include_in(&mut bounds);
                }
                write_contour(&mut data, contour);
                if seen.len() == MASK_CONTOURS_PER_PATH {
                    paths.push(IconPath::new(std::mem::take(&mut data), IconStyle::Fill));
                    seen.clear();
                }
            }
        };

        visit_runs(&self.segments, points, stroke, closed, &mut write);
        visit_joins(&self.segments, points, closed, write);
        if !data.is_empty() {
            paths.push(IconPath::new(data, IconStyle::Fill));
        }
        Some(Icon::new_with_mask_identity(
            paths,
            bounds?.rect()?,
            previous,
        ))
    }
}

// Simplify only the filled rectangles. Joins still use the original directed
// segments, including those at the ends of a retraced run.
fn visit_runs(
    segments: &[Option<Segment>],
    points: &[Point],
    stroke: Stroke,
    closed: bool,
    mut visit: impl FnMut(&[Point]),
) {
    let mut last = None;
    let mut write = |corners: &[Point; 4]| {
        let [a, b, c, d] = *corners;
        // Reversing a segment rotates its clockwise corner list by two.
        if last != Some(*corners) && last != Some([c, d, a, b]) {
            visit(corners);
            last = Some(*corners);
        }
    };
    let count = segments.len();
    let continues = |index: usize| {
        let previous = (index + count - 1) % count;
        // Offsetting each short edge rounds its corners independently. Only the
        // centerline can reliably identify a straight, forward slanted run.
        segments[previous].is_some()
            && segments[index].is_some()
            && continues_straight(
                points[previous],
                points[index],
                points[(index + 1) % points.len()],
            )
    };
    let first = if closed && continues(0) {
        (1..count).find(|&index| !continues(index)).unwrap_or(0)
    } else {
        0
    };
    let mut begin = first;
    while begin < first + count {
        let mut end = begin + 1;
        while end < first + count && continues(end % count) {
            end += 1;
        }
        if end > begin + 1
            && let Some(merged) =
                Segment::new(points[begin % count], points[end % points.len()], stroke)
        {
            write(&merged.corners);
        } else {
            // A combined span can exceed the representable segment length.
            for index in begin..end {
                if let Some(segment) = segments[index % count] {
                    write(&segment.corners);
                }
            }
        }
        begin = end;
    }
}

fn continues_straight(start: Point, joint: Point, end: Point) -> bool {
    let axis = usize::from(start[0] == joint[0]);
    turn(start, joint, end) == 0.0 && (joint[axis] > start[axis]) == (end[axis] > joint[axis])
}

fn visit_joins(
    segments: &[Option<Segment>],
    points: &[Point],
    closed: bool,
    mut visit: impl FnMut(&[Point]),
) {
    for index in 0..segments.len() {
        let next = (index + 1) % segments.len();
        if next == 0 && !closed {
            break;
        }
        let (Some(incoming), Some(outgoing)) = (segments[index], segments[next]) else {
            continue;
        };
        let joint = points[next];
        let direction = turn(points[index], joint, points[(next + 1) % points.len()]);
        if direction > 0.0 {
            visit(&[joint, incoming.corners[1], outgoing.corners[0]]);
        } else if direction < 0.0 {
            visit(&[joint, outgoing.corners[3], incoming.corners[2]]);
        }
    }
}

fn trim<Item>(scratch: &mut Vec<Item>, retained: usize) {
    scratch.clear();
    if scratch.capacity() > retained * 4 {
        scratch.shrink_to(retained);
    }
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    left: [f64; 2],
    right: [f64; 2],
    winding: i32,
}

impl Edge {
    fn height(self, coord: f64) -> f64 {
        let fraction = (coord - self.left[0]) / (self.right[0] - self.left[0]);
        (1.0 - fraction) * self.left[1] + fraction * self.right[1]
    }

    fn crossing(self, other: Self) -> Option<f64> {
        let left = self.left[0].max(other.left[0]);
        let right = self.right[0].min(other.right[0]);
        if left >= right {
            return None;
        }
        let from = self.height(left) - other.height(left);
        let to = self.height(right) - other.height(right);
        if from == 0.0 || to == 0.0 || from.is_sign_positive() == to.is_sign_positive() {
            return None;
        }
        let crossing = (right - left).mul_add(from / (from - to), left);
        (left < crossing && crossing < right).then_some(crossing)
    }
}

fn add_contour(edges: &mut Vec<Edge>, points: &[Point]) {
    for (&from, &to) in points.iter().zip(points.iter().cycle().skip(1)) {
        if from[0] < to[0] {
            edges.push(Edge {
                left: from.map(f64::from),
                right: to.map(f64::from),
                winding: 1,
            });
        } else if to[0] < from[0] {
            edges.push(Edge {
                left: to.map(f64::from),
                right: from.map(f64::from),
                winding: -1,
            });
        }
    }
}

/// Partitions the nonzero-winding union into disjoint trapezoids. Edge order is fixed
/// inside each slab bounded by vertices or intersections.
fn tessellate_union(
    edges: &mut [Edge],
    events: &mut Vec<f64>,
    active: &mut Vec<Edge>,
    triangles: &mut Vec<[Point; 3]>,
) -> Option<()> {
    events.clear();
    active.clear();
    triangles.clear();
    if edges.len() > MAX_UNION_EVENTS / 2 {
        return None;
    }
    edges.sort_unstable_by(|first, second| first.left[0].total_cmp(&second.left[0]));
    let mut remaining_work = MAX_UNION_WORK;
    for (index, &edge) in edges.iter().enumerate() {
        events.extend([edge.left[0], edge.right[0]]);
        for &other in edges[index + 1..]
            .iter()
            .take_while(|other| other.left[0] < edge.right[0])
        {
            remaining_work = remaining_work.checked_sub(1)?;
            if let Some(crossing) = edge.crossing(other) {
                events.push(crossing);
            }
        }
        if events.len() > MAX_UNION_EVENTS {
            return None;
        }
    }
    events.sort_unstable_by(f64::total_cmp);
    events.dedup();

    let mut remaining = edges.iter().copied().peekable();
    for pair in events.windows(2) {
        let (left, right) = (pair[0], pair[1]);
        active.retain(|edge| edge.right[0] > left);
        while let Some(edge) = remaining.next_if(|edge| edge.left[0] <= left) {
            active.push(edge);
        }
        // Charge for both the active-edge scan and the size of its sort.
        let count = active.len();
        let sort_steps = count.checked_ilog2().unwrap_or(0) as usize;
        remaining_work = remaining_work.checked_sub(count * (1 + sort_steps))?;
        let middle = left.midpoint(right);
        active.sort_unstable_by(|first, second| {
            first
                .height(middle)
                .total_cmp(&second.height(middle))
                .then_with(|| second.winding.cmp(&first.winding))
        });
        let mut winding = 0;
        let mut top = None;
        for &edge in active.iter() {
            let previous = winding;
            winding += edge.winding;
            if previous == 0 && winding != 0 {
                top = Some(edge);
            } else if winding == 0
                && let Some(top) = top.take()
            {
                append_trapezoid(triangles, left, right, top, edge);
                if triangles.len() > MAX_UNION_TRIANGLES {
                    return None;
                }
            }
        }
    }
    Some(())
}

fn append_trapezoid(
    triangles: &mut Vec<[Point; 3]>,
    left: f64,
    right: f64,
    top: Edge,
    bottom: Edge,
) {
    let corner = |coord, edge: Edge| [coord as f32, edge.height(coord) as f32];
    let [first, second, third, fourth] = [
        corner(left, top),
        corner(right, top),
        corner(right, bottom),
        corner(left, bottom),
    ];
    for triangle in [[first, second, third], [first, third, fourth]] {
        if turn(triangle[0], triangle[1], triangle[2]) > 0.0 {
            triangles.push(triangle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CanvasCmd, Painter2D};
    use super::*;
    use fret_render::Color;

    fn capacities(scratch: &StrokeUnion) -> [usize; 5] {
        [
            scratch.segments.capacity(),
            scratch.edges.capacity(),
            scratch.events.capacity(),
            scratch.active.capacity(),
            scratch.triangles.capacity(),
        ]
    }

    #[test]
    fn painter_clear_trims_high_water_scratch_without_regrowing_for_ordinary_strokes() {
        let mut painter = Painter2D::new();
        let command = CanvasCmd::CubicBezier {
            p0: [0.0, 0.0],
            p1: [12.0, 5.0],
            p2: [3.0, 11.0],
            p3: [9.0, -1.0],
            stroke_width: 2.0,
            color: Color::WHITE,
        };
        painter.push(command.clone());
        let mut expected = Vec::new();
        painter.tessellate(0.25, &mut expected);
        assert!(!expected.is_empty());

        let scratch = &mut painter.stroke.get_mut().unwrap().polyline.union;
        scratch.segments.reserve(8192);
        scratch.edges.reserve(8192);
        scratch.events.reserve(8192);
        scratch.active.reserve(8192);
        scratch.triangles.reserve(8192);
        painter.clear();
        let warmed = capacities(&painter.stroke.get_mut().unwrap().polyline.union);
        assert_eq!(warmed, [128, 256, 512, 256, 512]);
        let mut triangles = Vec::with_capacity(expected.len());
        for _ in 0..8 {
            painter.push(command.clone());
            painter.tessellate(0.25, &mut triangles);
            assert_eq!(triangles, expected);
            painter.clear();
            triangles.clear();
            assert_eq!(
                capacities(&painter.stroke.get_mut().unwrap().polyline.union),
                warmed
            );
            assert_eq!(triangles.capacity(), expected.len());
        }
    }

    #[test]
    fn slanted_collinear_run_matches_one_rectangle_in_sweep_and_fallback() {
        let points: Vec<_> = (0..=32_769)
            .map(|i| {
                let x = i as f32 / 1000.0;
                [x, x / 4.0]
            })
            .collect();
        let stroke = Stroke {
            width: 4.0,
            color: Color::WHITE,
        };
        let mut union = StrokeUnion::default();
        let endpoints = [points[0], points[32_769]];
        let expected = union
            .joined_triangles(&endpoints, stroke, false)
            .unwrap()
            .to_vec();
        assert!(!expected.is_empty());
        assert_eq!(
            union.joined_triangles(&points, stroke, false).unwrap(),
            expected
        );
        let icon = union.fallback_mask(&points, stroke, false, None).unwrap();
        assert_eq!(icon.paths().len(), 1);
        assert_eq!(icon.paths()[0].data().matches('M').count(), 1);
    }
}
