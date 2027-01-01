//! Connected-node navigation and host-styled edge geometry for a skill graph.

use fret_canvas::{PathBuilder, StrokeBatch, StrokeMesh, StrokeOptions, ViewPanner};
use fret_core::NavDirection;
use fret_render::Rect;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::unit_direction;

/// Stable identity for a navigable skill independent of its screen position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillNodeId(
    /// Unique graph key used to break navigation ties in ascending order.
    pub u64,
);

/// Skill location in the graph's data coordinate system.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkillNode {
    id: SkillNodeId,
    position: [f32; 2],
}

impl SkillNode {
    /// Creates a skill at the given data coordinates.
    pub const fn new(id: SkillNodeId, position: [f32; 2]) -> Self {
        Self { id, position }
    }

    /// Unique key referenced by graph edges and focus requests.
    pub const fn id(&self) -> SkillNodeId {
        self.id
    }

    /// Data coordinates, with positive Y down as in [`ViewPanner`].
    pub const fn position(&self) -> [f32; 2] {
        self.position
    }
}

/// A traversable connection. `from` to `to` sets the stroke direction for paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillEdge {
    from: SkillNodeId,
    to: SkillNodeId,
}

impl SkillEdge {
    /// Creates a directed skill connection.
    pub const fn new(from: SkillNodeId, to: SkillNodeId) -> Self {
        Self { from, to }
    }

    /// Node where the painted stroke starts.
    pub const fn from(&self) -> SkillNodeId {
        self.from
    }

    /// Node where the painted stroke ends.
    pub const fn to(&self) -> SkillNodeId {
        self.to
    }
}

#[derive(Debug)]
struct NodeState {
    position: [f32; 2],
    neighbors: SmallVec<[SkillNodeId; 4]>,
}

/// Retains graph connectivity, navigation focus and the canvas view transform.
#[derive(Debug)]
pub struct SkillGraphView {
    panner: ViewPanner,
    nodes: FxHashMap<SkillNodeId, NodeState>,
    edges: Vec<SkillEdge>,
    focused: Option<SkillNodeId>,
    edge_path: PathBuilder,
}

impl SkillGraphView {
    /// Each node has a unique ID and a finite position. Each edge joins a distinct
    /// pair of existing nodes. The lowest ID starts focused when the graph is nonempty.
    pub fn new(
        panner: ViewPanner,
        nodes: impl IntoIterator<Item = SkillNode>,
        edges: Vec<SkillEdge>,
    ) -> Option<Self> {
        let mut by_id = FxHashMap::default();
        for SkillNode { id, position } in nodes {
            if !position.into_iter().all(f32::is_finite)
                || by_id
                    .insert(
                        id,
                        NodeState {
                            position,
                            neighbors: SmallVec::new(),
                        },
                    )
                    .is_some()
            {
                return None;
            }
        }

        let mut connections = FxHashSet::default();
        for &SkillEdge { from, to } in &edges {
            if from == to || !connections.insert((from.min(to), from.max(to))) {
                return None;
            }
            by_id.get_mut(&from)?.neighbors.push(to);
            by_id.get_mut(&to)?.neighbors.push(from);
        }
        let focused = by_id.keys().min().copied();
        Some(Self {
            panner,
            nodes: by_id,
            edges,
            focused,
            edge_path: PathBuilder::new(),
        })
    }

    /// Borrows the transform mapping graph data to the viewport.
    pub fn panner(&self) -> &ViewPanner {
        &self.panner
    }

    /// Allows the host to adjust canvas pan and zoom in place.
    pub fn panner_mut(&mut self) -> &mut ViewPanner {
        &mut self.panner
    }

    /// Projects a known node to finite screen coordinates, returning `None` otherwise.
    pub fn screen_position(&self, id: SkillNodeId) -> Option<[f64; 2]> {
        let position = self.nodes.get(&id)?.position.map(f64::from);
        let screen = self.panner.data_to_screen(position);
        screen.into_iter().all(f64::is_finite).then_some(screen)
    }

    /// Returns the current navigation target, if the graph has nodes.
    pub fn focused(&self) -> Option<SkillNodeId> {
        self.focused
    }

    /// Focuses a known skill and returns false for an unknown identity.
    pub fn focus(&mut self, id: SkillNodeId) -> bool {
        if !self.nodes.contains_key(&id) {
            return false;
        }
        self.focused = Some(id);
        true
    }

    /// Takes one directional step toward the best-aligned connected skill.
    pub fn navigate_dpad(&mut self, direction: NavDirection) -> Option<SkillNodeId> {
        self.navigate_stick(match direction {
            NavDirection::Up => [0.0, -1.0],
            NavDirection::Down => [0.0, 1.0],
            NavDirection::Left => [-1.0, 0.0],
            NavDirection::Right => [1.0, 0.0],
            NavDirection::UpLeft => [-1.0, -1.0],
            NavDirection::UpRight => [1.0, -1.0],
            NavDirection::DownLeft => [-1.0, 1.0],
            NavDirection::DownRight => [1.0, 1.0],
        })
    }

    /// Applies one routed navigation step using a stick vector in screen axes. The
    /// best-aligned connected node in the forward half-plane wins. Ties go to the
    /// nearer node, then to the lowest stable ID. The host controls navigation repeat.
    pub fn navigate_stick(&mut self, direction: [f32; 2]) -> Option<SkillNodeId> {
        let [dx, dy] = unit_direction(direction)?.map(f64::from);
        let current = self.nodes.get(&self.focused?)?;
        let [x, y] = current.position.map(f64::from);
        let (next, _, _) = current
            .neighbors
            .iter()
            .filter_map(|&id| {
                let [to_x, to_y] = self.nodes.get(&id)?.position.map(f64::from);
                let [to_x, to_y] = [to_x - x, to_y - y];
                let distance = to_x.hypot(to_y);
                if distance == 0.0 {
                    return None;
                }
                let dot = dx * (to_x / distance) + dy * (to_y / distance);
                (dot > 0.0).then_some((id, dot, distance))
            })
            .max_by(|(a, a_dot, a_distance), (b, b_dot, b_distance)| {
                a_dot
                    .total_cmp(b_dot)
                    .then_with(|| b_distance.total_cmp(a_distance))
                    .then_with(|| b.cmp(a))
            })?;
        self.focused = Some(next);
        Some(next)
    }

    /// Appends projected edges to a cleared mesh or a mesh at a batch boundary.
    /// Stroke options and cull bounds use logical pixels in the panner's screen space.
    /// Each edge has its own dash and paint progression. The caller owns clipping and drawing.
    pub fn append_edges(
        &mut self,
        mesh: &mut StrokeMesh,
        options: StrokeOptions<'_>,
        scale_factor: f32,
        tolerance: f32,
        cull_rect: Option<Rect>,
    ) -> Option<StrokeBatch> {
        let start = mesh.indices.len();
        for &edge in &self.edges {
            let (Some(from), Some(to)) = (
                self.screen_position(edge.from),
                self.screen_position(edge.to),
            ) else {
                continue;
            };
            self.edge_path
                .clear()
                .move_to(from.map(|value| value as f32))
                .line_to(to.map(|value| value as f32));
            mesh.append_path(
                self.edge_path.as_path(),
                options,
                scale_factor,
                tolerance,
                cull_rect,
            );
        }
        if mesh.indices.len() == start {
            return None;
        }
        mesh.finish_batch()
    }
}
