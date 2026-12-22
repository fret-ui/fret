use std::ops::Range;

use fret_canvas::{PathBuilder, path::FlattenedEdge, sample_cubic_at_t};
use fret_render::{Color, Rect};

use crate::{
    EdgeId, GraphEdge, GraphNodeId, GraphPoint,
    geometry::{FLATNESS_PX, PaneWire},
};

#[derive(Debug, Default)]
pub(super) struct Crossings {
    viewport: Rect,
    half_gap: f64,
    remaining: usize,
    wires: Vec<Wire>,
    chords: Vec<FlattenedEdge>,
    sweep: Vec<(usize, f32)>,
    gaps: Vec<Range<f64>>,
}

#[derive(Debug)]
struct Wire {
    id: EdgeId,
    nodes: [GraphNodeId; 2],
    projected: PaneWire,
    color: Color,
    chords: Range<usize>,
}

impl Crossings {
    pub(super) fn prepare<'a>(
        &mut self,
        visible: impl Iterator<Item = (&'a GraphEdge, PaneWire, Color)>,
        viewport: Rect,
        width_px: f32,
        max_crossings: usize,
    ) {
        self.viewport = viewport;
        self.half_gap = f64::from(width_px) * 0.5;
        self.remaining = max_crossings;
        self.wires.clear();
        self.chords.clear();
        self.sweep.clear();
        let mut path = PathBuilder::new();
        for (edge, projected, color) in visible {
            let start = self.chords.len();
            if color.a > 0.0 {
                let [from, first, second, to] = projected.cubic;
                path.clear().move_to(from).cubic_to(first, second, to);
                path.as_path()
                    .flatten(FLATNESS_PX, |chord| self.chords.push(chord));
            }
            self.wires.push(Wire {
                id: edge.id,
                nodes: [edge.from_node, edge.to_node],
                projected,
                color,
                chords: start..self.chords.len(),
            });
        }
        self.sweep.extend(
            self.wires
                .iter()
                .enumerate()
                .filter_map(|(index, wire)| (!wire.chords.is_empty()).then_some((index, 0.0))),
        );
        self.sweep.sort_unstable_by(|&(a, _), &(b, _)| {
            self.wires[a].projected.bounds()[0][0]
                .total_cmp(&self.wires[b].projected.bounds()[0][0])
                .then(a.cmp(&b))
        });
        let mut right = f32::NEG_INFINITY;
        for (index, max_right) in &mut self.sweep {
            right = right.max(self.wires[*index].projected.bounds()[1][0]);
            *max_right = right;
        }
    }

    pub(super) fn len(&self) -> usize {
        self.wires.len()
    }

    pub(super) fn wire(&self, index: usize) -> (EdgeId, PaneWire, Color) {
        let wire = &self.wires[index];
        (wire.id, wire.projected, wire.color)
    }

    pub(super) fn emit(
        &mut self,
        lower: usize,
        cap_extension_px: f32,
        mut emit: impl FnMut([GraphPoint; 4]) -> bool,
    ) -> bool {
        let wire = &self.wires[lower];
        let cubic = wire.projected.cubic;
        let range = wire.chords.clone();
        if self.remaining == 0 || range.is_empty() {
            return emit(cubic);
        }
        let total = self.chords[range.end - 1].arc_length[1];
        self.gaps.clear();
        if total > 0.0 {
            self.find_gaps(lower, total, self.half_gap + f64::from(cap_extension_px));
        }
        if self.gaps.is_empty() {
            return emit(cubic);
        }
        let chords = &self.chords[range];
        self.gaps
            .sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
        let mut drawn = false;
        let mut cursor = 0.0;
        for gap in &self.gaps {
            if gap.start > cursor {
                drawn |= emit(subcurve(
                    cubic,
                    parameter(cubic, chords, cursor),
                    parameter(cubic, chords, gap.start),
                ));
            }
            cursor = cursor.max(gap.end);
        }
        if cursor < total {
            drawn |= emit(subcurve(cubic, parameter(cubic, chords, cursor), 1.0));
        }
        drawn
    }

    fn find_gaps(&mut self, lower: usize, total: f64, half_gap: f64) {
        let wire = &self.wires[lower];
        let [[left, top], [right, bottom]] = wire.projected.bounds();
        let start = self
            .sweep
            .partition_point(|&(_, max_right)| max_right < left);
        for &(upper, _) in &self.sweep[start..] {
            let other = &self.wires[upper];
            let [[other_left, other_top], [other_right, other_bottom]] = other.projected.bounds();
            if other_left > right {
                break;
            }
            if upper <= lower
                || other_right < left
                || other_top > bottom
                || other_bottom < top
                || wire.nodes.iter().any(|id| other.nodes.contains(id))
            {
                continue;
            }
            for a in &self.chords[wire.chords.clone()] {
                for b in &self.chords[other.chords.clone()] {
                    let Some((t, u)) =
                        transverse_crossing(a, b, wire.projected.cubic, other.projected.cubic)
                    else {
                        continue;
                    };
                    if u == 0.0 && b.t[0] == 0.0 || t == 0.0 && a.t[0] == 0.0 {
                        continue;
                    }
                    let [x, y] = lerp(a.points[0], a.points[1], t);
                    if !self.viewport.contains(x, y) {
                        continue;
                    }
                    let center = (a.arc_length[1] - a.arc_length[0]).mul_add(t, a.arc_length[0]);
                    let gap = (center - half_gap).max(0.0)..(center + half_gap).min(total);
                    self.gaps.push(gap);
                    self.remaining -= 1;
                    if self.remaining == 0 {
                        return;
                    }
                }
            }
        }
    }
}

fn transverse_crossing(
    a: &FlattenedEdge,
    b: &FlattenedEdge,
    first: [GraphPoint; 4],
    second: [GraphPoint; 4],
) -> Option<(f64, f64)> {
    if (0..2).any(|axis| {
        let [a0, a1] = a.points.map(|point| point[axis]);
        let [b0, b1] = b.points.map(|point| point[axis]);
        a0.max(a1) < b0.min(b1) || b0.max(b1) < a0.min(a1)
    }) {
        return None;
    }
    let delta = |p: GraphPoint, q: GraphPoint| {
        [
            f64::from(p[0]) - f64::from(q[0]),
            f64::from(p[1]) - f64::from(q[1]),
        ]
    };
    let cross = |[x, y]: [f64; 2], [u, v]: [f64; 2]| x * v - y * u;
    let r = delta(a.points[1], a.points[0]);
    let s = delta(b.points[1], b.points[0]);
    let denom = cross(r, s);
    if denom == 0.0 {
        return None;
    }
    let d = delta(b.points[0], a.points[0]);
    let (t, u) = (cross(d, s) / denom, cross(d, r) / denom);
    // Give each flattened vertex to one chord and ignore grazing tangencies.
    if !(0.0..1.0).contains(&t) || !(0.0..1.0).contains(&u) {
        return None;
    }
    let tangent = |cubic, chord, ratio| {
        sample_cubic_at_t(cubic, chord_parameter(cubic, chord, ratio))
            .tangent
            .map(f64::from)
    };
    (cross(tangent(first, a, t), tangent(second, b, u)).abs() > 0.05).then_some((t, u))
}

// Even a perfectly flat cubic can have nonuniform speed. Invert its projection
// along this chord, keeping the root bracketed inside the flattened interval.
fn chord_parameter(cubic: [GraphPoint; 4], chord: &FlattenedEdge, ratio: f64) -> f32 {
    let [mut lo, mut hi] = chord.t;
    if ratio <= 0.0 {
        return lo;
    }
    if ratio >= 1.0 {
        return hi;
    }
    let [a, b] = chord.points.map(|p| p.map(f64::from));
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let target = ratio * (dx * dx + dy * dy);
    let [p, q, r, s] = cubic.map(|[x, y]| (f64::from(x) - a[0]) * dx + (f64::from(y) - a[1]) * dy);
    for _ in 0..24 {
        let mid = lo.midpoint(hi);
        let t = f64::from(mid);
        let u = 1.0 - t;
        let projection = u * u * (u * p + 3.0 * t * q) + t * t * (3.0 * u * r + t * s);
        if projection < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo.midpoint(hi)
}

fn parameter(cubic: [GraphPoint; 4], chords: &[FlattenedEdge], distance: f64) -> f32 {
    let i = chords.partition_point(|edge| edge.arc_length[1] <= distance);
    chords.get(i).map_or(1.0, |chord| {
        let [start, end] = chord.arc_length;
        chord_parameter(cubic, chord, (distance - start) / (end - start))
    })
}

fn lerp(a: GraphPoint, b: GraphPoint, t: f64) -> GraphPoint {
    std::array::from_fn(|axis| (f64::from(a[axis]) * (1.0 - t) + f64::from(b[axis]) * t) as f32)
}

fn split([a, b, c, d]: [GraphPoint; 4], t: f64) -> [[GraphPoint; 4]; 2] {
    let [ab, bc, cd] = [lerp(a, b, t), lerp(b, c, t), lerp(c, d, t)];
    let [abc, bcd] = [lerp(ab, bc, t), lerp(bc, cd, t)];
    let joint = lerp(abc, bcd, t);
    [[a, ab, abc, joint], [joint, bcd, cd, d]]
}

fn subcurve(cubic: [GraphPoint; 4], from: f32, to: f32) -> [GraphPoint; 4] {
    let [start, _] = split(cubic, f64::from(to));
    if from > 0.0 && to > 0.0 {
        split(start, f64::from(from) / f64::from(to))[1]
    } else {
        start
    }
}
