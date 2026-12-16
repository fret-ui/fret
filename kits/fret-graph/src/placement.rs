use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

use fret_canvas::SnapGrid;
use fret_render::Rect;
use smallvec::SmallVec;

use crate::{
    GraphEdit, GraphNodeId, GraphPoint, GraphSelectId, GraphSnapshot, GroupId,
    geometry::{node_rect, node_visible},
    model::{finite, node_bounds, padded, valid_rect},
    transaction::MoveBaseline,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapConfig {
    /// World units between grid lines. Zero disables grid snapping.
    pub grid_step: f32,
    pub snap_enabled: bool,
    /// Alignment magnet distance in logical screen pixels. Zero disables guides.
    pub guide_tolerance: f32,
}

impl Default for SnapConfig {
    fn default() -> Self {
        Self {
            grid_step: 16.0,
            snap_enabled: false,
            guide_tolerance: 5.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlignmentGuide {
    /// Horizontal or vertical segment in world coordinates.
    pub segment: [GraphPoint; 2],
}

impl SnapConfig {
    pub(crate) fn valid(self) -> bool {
        [self.grid_step, self.guide_tolerance]
            .into_iter()
            .all(|value| value.is_finite() && value >= 0.0)
    }

    pub(crate) fn grid(self) -> Option<SnapGrid> {
        SnapGrid::new(f64::from(self.grid_step)).filter(|_| self.snap_enabled)
    }

    fn snap(self, position: f64) -> f64 {
        self.grid().map_or(position, |grid| grid.snap(position))
    }

    pub(crate) fn apply(
        self,
        index: &AnchorIndex,
        snapshot: &GraphSnapshot,
        baseline: &MoveBaseline,
        raw: GraphPoint,
        zoom: f64,
    ) -> (GraphPoint, Guides) {
        if !self.snap_enabled || !finite(raw) || raw == [0.0; 2] {
            return (raw, Guides::new());
        }
        let moved = translate(baseline.bounds, raw);
        let mut matched = std::array::from_fn(|axis| {
            index.nearest(
                axis,
                anchors(moved, axis).into_iter().enumerate(),
                self,
                zoom,
                |id| {
                    baseline
                        .nodes
                        .binary_search_by_key(&id, |entry| entry.node)
                        .is_ok()
                },
            )
        });
        let mut delta: GraphPoint = std::array::from_fn(|axis| {
            if let Some(hit) = matched[axis] {
                raw[axis] + hit.offset
            } else {
                let anchor = f64::from(baseline.anchor[axis]);
                (self.snap(anchor + f64::from(raw[axis])) - anchor) as f32
            }
        });
        // Intersect each member's allowed translation. Clamping nodes separately
        // would shear a selection that spans more than one group.
        if baseline.group.is_none() {
            for entry in baseline.nodes.iter() {
                let Some(node) = snapshot.node(entry.node) else {
                    continue;
                };
                let Some(parent) = node.group.and_then(|id| snapshot.group(id)) else {
                    continue;
                };
                for axis in 0..2 {
                    let [start, _, end] = anchors(parent.rect, axis);
                    let min = (start - entry.before[axis]).min(0.0);
                    let max = (end - entry.before[axis] - node.size[axis]).max(0.0);
                    let clamped = delta[axis].clamp(min, max);
                    if clamped != delta[axis] {
                        matched[axis] = None;
                        delta[axis] = clamped;
                    }
                }
            }
        }
        (
            delta,
            guides(snapshot, translate(baseline.bounds, delta), matched),
        )
    }
}

pub(crate) type Guides = SmallVec<[AlignmentGuide; 2]>;

#[derive(Debug, Clone, Copy)]
struct Coordinate(f32);

impl Ord for Coordinate {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}
impl PartialOrd for Coordinate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Coordinate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Coordinate {}

/// Committed anchors remain fixed during a gesture. Live projections only change
/// excluded nodes, so neither preview nor rollback needs a tree insertion.
#[derive(Debug, Default)]
pub(crate) struct AnchorIndex {
    axes: [BTreeMap<(Coordinate, usize), BTreeSet<GraphNodeId>>; 2],
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Match {
    offset: f32,
    node: GraphNodeId,
    moving: usize,
    fixed: usize,
}

impl AnchorIndex {
    pub fn update(&mut self, id: GraphNodeId, before: Option<Rect>, after: Rect) {
        for (axis, tree) in self.axes.iter_mut().enumerate() {
            if let Some(rect) = before {
                for (slot, value) in anchors(rect, axis).into_iter().enumerate() {
                    let key = (Coordinate(value), slot);
                    if let Some(group) = tree.get_mut(&key) {
                        group.remove(&id);
                        if group.is_empty() {
                            tree.remove(&key);
                        }
                    }
                }
            }
            for (slot, value) in anchors(after, axis).into_iter().enumerate() {
                tree.entry((Coordinate(value), slot))
                    .or_default()
                    .insert(id);
            }
        }
    }

    fn nearest(
        &self,
        axis: usize,
        moving: impl IntoIterator<Item = (usize, f32)>,
        snap: SnapConfig,
        zoom: f64,
        mut excluded: impl FnMut(GraphNodeId) -> bool,
    ) -> Option<Match> {
        if !snap.snap_enabled || snap.guide_tolerance == 0.0 {
            return None;
        }
        let tolerance = f64::from(snap.guide_tolerance) / zoom;
        // Round the band outward. The final test uses the original f32 offset.
        let radius = (tolerance as f32).next_up();
        let mut best = None::<Match>;
        for (slot, from) in moving {
            if !from.is_finite() {
                continue;
            }
            let start = (Coordinate((from - radius).next_down()), 0);
            let end = (Coordinate((from + radius).next_up()), 2);
            for (&(Coordinate(to), fixed), ids) in self.axes[axis].range(start..=end) {
                if (slot == 1) != (fixed == 1) {
                    continue;
                }
                // A coordinate and kind have identical distance. Only the lowest eligible ID can win.
                let Some(node) = ids.iter().copied().find(|&id| !excluded(id)) else {
                    continue;
                };
                let offset = to - from;
                if f64::from(offset.abs()) <= tolerance
                    && best.is_none_or(|old| {
                        (offset.abs(), node, slot, fixed)
                            < (old.offset.abs(), old.node, old.moving, old.fixed)
                    })
                {
                    best = Some(Match {
                        offset,
                        node,
                        moving: slot,
                        fixed,
                    });
                }
            }
        }
        best
    }
}

fn guides(snapshot: &GraphSnapshot, moved: Rect, matched: [Option<Match>; 2]) -> Guides {
    let mut result = Guides::new();
    for (axis, hit) in matched.into_iter().enumerate() {
        let Some(hit) = hit else {
            continue;
        };
        let Some(node) = snapshot.node(hit.node) else {
            continue;
        };
        let fixed = node_rect(node);
        let line = anchors(fixed, axis)[hit.fixed];
        let across = 1 - axis;
        let moving = anchors(moved, across);
        let fixed = anchors(fixed, across);
        let mut segment = [[line; 2]; 2];
        segment[0][across] = moving[0].min(fixed[0]);
        segment[1][across] = moving[2].max(fixed[2]);
        result.push(AlignmentGuide { segment });
    }
    result
}

fn translate(rect: Rect, delta: GraphPoint) -> Rect {
    Rect::new(
        rect.x + delta[0],
        rect.y + delta[1],
        rect.width,
        rect.height,
    )
}

fn anchors(rect: Rect, axis: usize) -> [f32; 3] {
    let start = [rect.x, rect.y][axis];
    let end = start + [rect.width, rect.height][axis];
    [start, start.midpoint(end), end]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResizeTarget {
    Group(GroupId),
    Node(GraphNodeId),
}

impl ResizeTarget {
    pub(crate) fn from_selection(id: GraphSelectId) -> Option<Self> {
        match id {
            GraphSelectId::Node(node) => Some(Self::Node(node)),
            GraphSelectId::Group(group) => Some(Self::Group(group)),
            GraphSelectId::Edge(_) => None,
        }
    }

    pub(crate) fn bounds(self, snapshot: &GraphSnapshot) -> Option<(Rect, f32)> {
        match self {
            Self::Node(id) => {
                let node = snapshot.node(id)?;
                (!node.collapsed && !node.flags.locked && node_visible(snapshot, node))
                    .then(|| (node_rect(node), 0.0))
            }
            Self::Group(id) => {
                let group = snapshot.group(id)?;
                (!group.collapsed).then_some((group.rect, group.padding))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResizeHandle {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeHandle {
    pub(crate) const ALL: [Self; 8] = [
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    fn axes(self) -> [usize; 2] {
        match self {
            Self::Left => [0, 1],
            Self::Right => [2, 1],
            Self::Top => [1, 0],
            Self::Bottom => [1, 2],
            Self::TopLeft => [0, 0],
            Self::TopRight => [2, 0],
            Self::BottomLeft => [0, 2],
            Self::BottomRight => [2, 2],
        }
    }

    pub(crate) fn position(self, rect: Rect) -> GraphPoint {
        let [horizontal, vertical] = self.axes();
        [anchors(rect, 0)[horizontal], anchors(rect, 1)[vertical]]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeGrip {
    pub target: ResizeTarget,
    pub handle: ResizeHandle,
    /// Screen-space bounds of the grip.
    pub rect: Rect,
}

#[derive(Debug)]
pub(crate) struct ResizeBaseline {
    pub target: ResizeTarget,
    pub before: Rect,
    limit: Option<Rect>,
    children: Option<Rect>,
    padding: f32,
}

impl ResizeBaseline {
    pub fn new(snapshot: &GraphSnapshot, target: ResizeTarget) -> Option<Self> {
        let (before, padding) = target.bounds(snapshot)?;
        let (limit, children) = match target {
            ResizeTarget::Node(id) => (
                snapshot
                    .node(id)?
                    .group
                    .and_then(|id| snapshot.group(id))
                    .map(|group| group.rect),
                None,
            ),
            ResizeTarget::Group(id) => {
                let mut rects = snapshot
                    .nodes()
                    .filter(|node| node.group == Some(id))
                    .map(|node| node_bounds(node.position, node.size));
                let children = if let Some(first) = rects.next() {
                    Some(rects.try_fold(first, Rect::bounding_union)?)
                } else {
                    None
                };
                (None, children)
            }
        };
        Some(Self {
            target,
            before,
            limit,
            children,
            padding,
        })
    }

    pub fn resized(
        &self,
        handle: ResizeHandle,
        shift: [f64; 2],
        snap: SnapConfig,
        zoom: f64,
        index: &AnchorIndex,
        snapshot: &GraphSnapshot,
    ) -> Option<(Rect, Guides)> {
        let mut matched = [None; 2];
        let mut start = [self.before.x, self.before.y];
        let mut size = [self.before.width, self.before.height];
        for (axis, edge) in handle.axes().into_iter().enumerate() {
            if edge == 1 || shift[axis] == 0.0 {
                continue;
            }
            let first = f64::from(start[axis]);
            let last = first + f64::from(size[axis]);
            let minimum = f64::from(size[axis].min(24.0));
            let extent = |rect: Rect| {
                let min = f64::from([rect.x, rect.y][axis]);
                [min, min + f64::from([rect.width, rect.height][axis])]
            };
            let parent = self.limit.map(extent);
            let children = self.children.map(extent);
            // Constraints override magnets, which in turn override the grid.
            let raw = if edge == 0 { first } else { last } + shift[axis];
            let hit = index.nearest(axis, [(edge, raw as f32)], snap, zoom, |id| {
                self.target == ResizeTarget::Node(id)
            });
            let proposed = hit
                .and_then(|hit| {
                    snapshot
                        .node(hit.node)
                        .map(|node| f64::from(anchors(node_rect(node), axis)[hit.fixed]))
                })
                .unwrap_or_else(|| snap.snap(raw));
            let (lower, upper) = if edge == 0 {
                (
                    parent.map_or(f64::NEG_INFINITY, |p| p[0]),
                    children.map_or(last - minimum, |c| (last - minimum).min(c[0])),
                )
            } else {
                (
                    children.map_or(first + minimum, |c| (first + minimum).max(c[1])),
                    parent.map_or(f64::INFINITY, |p| p[1]),
                )
            };
            if lower > upper || !proposed.is_finite() {
                return None;
            }
            let moving = proposed.clamp(lower, upper);
            // Store the leading edge first. Its rounding error must not enter the fixed edge.
            let origin = if edge == 0 {
                moving as f32
            } else {
                start[axis]
            };
            let from = f64::from(origin);
            let length = ((if edge == 0 { last } else { moving }) - from) as f32;
            let to = from + f64::from(length);
            let actual = if edge == 0 { from } else { to };
            if (edge == 0 && to != last)
                || f64::from(length) < minimum
                || !(lower..=upper).contains(&actual)
                || parent.is_some_and(|p| from < p[0] || to > p[1])
                || children.is_some_and(|c| from > c[0] || to < c[1])
            {
                return None;
            }
            if proposed == actual {
                matched[axis] = hit;
            }
            start[axis] = origin;
            size[axis] = length;
        }
        let after = node_bounds(start, size);
        (valid_rect(after) && valid_rect(padded(after, self.padding)))
            .then(|| (after, guides(snapshot, after, matched)))
    }

    pub fn edit(&self, after: Rect) -> GraphEdit {
        let before = self.before;
        match self.target {
            ResizeTarget::Node(node) => GraphEdit::ResizeNode {
                node,
                before,
                after,
            },
            ResizeTarget::Group(group) => GraphEdit::ResizeGroup {
                group,
                before,
                after,
            },
        }
    }
}

#[cfg(test)]
mod tests;
