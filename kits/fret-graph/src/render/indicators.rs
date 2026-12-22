use fret_canvas::{Painter2D, Stroke};
use fret_render::DrawList;

use crate::{
    GraphController, GraphNode, GraphNodeId, GraphPoint, GraphSelectId, OffscreenIndicatorPolicy,
    geometry::{node_rect, node_visible},
};

use super::GraphPaint;

#[derive(Debug, Default)]
pub(super) struct Indicators {
    candidates: Vec<Indicator>,
    sectors: Vec<Option<Indicator>>,
}

#[derive(Debug, Clone, Copy)]
struct Indicator {
    id: GraphNodeId,
    tip: GraphPoint,
    direction: GraphPoint,
    distance: f64,
    selected: bool,
}

impl Indicators {
    pub(super) fn paint(
        &mut self,
        graph: &GraphController,
        paint: &GraphPaint,
        draw: &mut DrawList,
    ) {
        let OffscreenIndicatorPolicy::Active {
            max_indicators,
            cluster_distance_px,
            selected_only,
            .. // Expanded groups are separate from GraphNode in this model.
        } = graph.render_options().offscreen_indicators
        else {
            return;
        };
        if max_indicators == 0 {
            return;
        }
        self.candidates.clear();
        let viewport = graph.viewport();
        let [half_width, half_height] = [viewport.width, viewport.height].map(|size| size * 0.5);
        let half = [half_width, half_height].map(|half| half - (half * 0.5).min(14.0));
        let screen_center = [viewport.x + half_width, viewport.y + half_height];
        let [cx, cy] = graph.view().center();
        let [[left, top], [right, bottom]] = graph.view().visible_data_bounds();
        // One winner per perimeter sector, even for a very large selection.
        let slots = max_indicators.min(graph.snapshot().nodes().len()).max(1);
        self.sectors.clear();
        self.sectors.resize(slots.saturating_mul(4), None);
        let mut add_candidate = |node: &GraphNode, selected| {
            if !node_visible(graph.snapshot(), node) {
                return;
            }
            let rect = node_rect(node);
            let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(f64::from);
            if x <= right && x + width >= left && y <= bottom && y + height >= top {
                return;
            }
            let dx = (x - cx) + width * 0.5;
            let dy = (y - cy) + height * 0.5;
            let distance = dx.hypot(dy);
            if distance == 0.0 || !distance.is_finite() {
                return;
            }
            let direction = [(dx / distance) as f32, (dy / distance) as f32];
            let reach = (half[0] / direction[0].abs()).min(half[1] / direction[1].abs());
            let tip =
                std::array::from_fn(|axis| reach.mul_add(direction[axis], screen_center[axis]));
            let axis = usize::from(direction[1].abs() * half[0] > direction[0].abs() * half[1]);
            let side = 2 * axis + usize::from(direction[axis] > 0.0);
            let fraction = 0.5 + 0.5 * reach * direction[1 - axis] / half[1 - axis];
            let sector = side * slots + ((fraction * slots as f32) as usize).min(slots - 1);
            let candidate = Indicator {
                id: node.id,
                tip,
                direction,
                distance,
                selected,
            };
            let winner = &mut self.sectors[sector];
            if winner.is_none_or(|current| candidate.priority(&current).is_lt()) {
                *winner = Some(candidate);
            }
        };
        // A select-all must not turn the spatial sample into a full scan.
        let sample_limit = slots.saturating_mul(4);
        let selection_limit = if selected_only {
            graph.selection().len()
        } else {
            sample_limit
        };
        for id in graph.selection().iter().take(selection_limit) {
            if let GraphSelectId::Node(id) = id
                && let Some(node) = graph.snapshot().node(id)
            {
                add_candidate(node, true);
            }
        }
        if !selected_only {
            graph
                .geometry()
                .offscreen_nodes([[left, top], [right, bottom]], sample_limit, |id| {
                    if let Some(node) = graph.snapshot().node(id) {
                        add_candidate(node, graph.selection().contains(GraphSelectId::Node(id)));
                    }
                });
        }
        self.candidates
            .extend(self.sectors.iter().flatten().copied());
        self.candidates.sort_unstable_by(Indicator::priority);
        let spacing = cluster_distance_px.max(0.0);
        let mut count = 0;
        for index in 0..self.candidates.len() {
            let indicator = self.candidates[index];
            if self.candidates[..count].iter().any(|other| {
                (other.tip[0] - indicator.tip[0]).hypot(other.tip[1] - indicator.tip[1]) <= spacing
            }) {
                continue;
            }
            indicator.paint(paint, draw);
            self.candidates[count] = indicator;
            count += 1;
            if count == max_indicators {
                break;
            }
        }
    }
}

impl Indicator {
    fn priority(&self, other: &Self) -> std::cmp::Ordering {
        other
            .selected
            .cmp(&self.selected)
            .then(self.distance.total_cmp(&other.distance))
            .then(self.id.cmp(&other.id))
    }

    fn paint(self, paint: &GraphPaint, draw: &mut DrawList) {
        let [x, y] = self.tip;
        let [dx, dy] = self.direction;
        let tail = [x - dx * 6.0, y - dy * 6.0];
        let left = [tail[0] - dy * 3.5, tail[1] + dx * 3.5];
        let right = [tail[0] + dy * 3.5, tail[1] - dx * 3.5];
        let color = if self.selected {
            paint.selection
        } else {
            paint.port
        };
        Painter2D::emit_segments(
            draw,
            [[left, self.tip], [right, self.tip]],
            Stroke { width: 1.5, color },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GraphConfig, GraphRenderOptions, GraphSnapshot};
    use fret_render::Rect;

    #[test]
    fn dense_offscreen_clusters_have_bounded_visits_and_storage() {
        let snapshot = GraphSnapshot::new(
            (1..=16_384).map(|i| {
                let distance = 1000.0 + i as f32;
                let center = match i % 4 {
                    0 => [distance, 100.],
                    1 => [-distance, 100.],
                    2 => [100., distance],
                    _ => [100., -distance],
                };
                GraphNode::new(GraphNodeId(i), "Card", center, [10., 10.])
            }),
            [],
            [],
        )
        .unwrap();
        let mut graph = GraphController::new(
            snapshot,
            Rect::new(0., 0., 200., 200.),
            GraphConfig::default(),
        )
        .unwrap();
        graph.set_view([100., 100.], 1.);
        let options = GraphRenderOptions {
            offscreen_indicators: OffscreenIndicatorPolicy::Active {
                max_indicators: 4,
                selected_only: false,
                include_containers: false,
                cluster_distance_px: 12.,
            },
            ..Default::default()
        };
        graph.set_render_options(options);
        let mut visits = 0;
        graph
            .geometry()
            .offscreen_nodes([[0., 0.], [200., 200.]], 16, |_| visits += 1);
        assert!((4..=64).contains(&visits));
        let mut indicators = Indicators::default();
        let mut draw = DrawList::new();
        let paint = GraphPaint::default();
        indicators.paint(&graph, &paint, &mut draw);
        assert_eq!(draw.commands().len(), 24);
        assert!(indicators.candidates.len() <= 16);
        assert_eq!(indicators.sectors.len(), 16);
        let (_, allocations) = fret_test::measure_allocations(|| {
            for _ in 0..32 {
                draw.clear();
                indicators.paint(&graph, &paint, &mut draw);
            }
        });
        assert_eq!(allocations, 0);
    }
}
