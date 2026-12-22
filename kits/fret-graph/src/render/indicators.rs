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
            self.candidates.push(Indicator {
                id: node.id,
                tip,
                direction,
                distance,
                selected,
            });
        };
        if selected_only {
            for id in graph.selection().iter() {
                if let GraphSelectId::Node(id) = id
                    && let Some(node) = graph.snapshot().node(id)
                {
                    add_candidate(node, true);
                }
            }
        } else {
            for node in graph.snapshot().nodes() {
                add_candidate(
                    node,
                    graph.selection().contains(GraphSelectId::Node(node.id)),
                );
            }
        }
        self.candidates.sort_unstable_by(|a, b| {
            b.selected
                .cmp(&a.selected)
                .then(a.distance.total_cmp(&b.distance))
                .then(a.id.cmp(&b.id))
        });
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
