use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    EdgeId, GraphNode, GraphPoint, GraphSnapshot, PortRef, PortSide, PortSlot,
    SideAnchorFanOutPolicy,
};

use super::{node_rect, node_visible, world_bounds};

#[derive(Debug)]
pub(super) struct FanOut {
    inset: f32,
    spacing: f32,
    ports: FxHashMap<PortRef, FanPort>,
    offsets: FxHashMap<EdgeId, [GraphPoint; 2]>,
    pending: FxHashSet<PortRef>,
}

#[derive(Debug)]
struct FanPort {
    side: PortSide,
    peers: Vec<Peer>,
}

#[derive(Debug)]
struct Peer {
    port: PortRef,
    edge: EdgeId,
    end: usize,
    angle: f64,
}

impl FanOut {
    pub(super) fn new(snapshot: &GraphSnapshot, policy: SideAnchorFanOutPolicy) -> Option<Self> {
        let SideAnchorFanOutPolicy::SpreadPeers {
            corner_inset,
            preferred_spacing,
        } = policy
        else {
            return None;
        };
        if !preferred_spacing.is_finite() || preferred_spacing <= 0.0 {
            return None;
        }
        let inset = if corner_inset.is_finite() {
            corner_inset.clamp(0.0, 0.45)
        } else {
            0.0
        };
        let mut fan = Self {
            inset,
            spacing: preferred_spacing,
            ports: FxHashMap::default(),
            offsets: FxHashMap::default(),
            pending: FxHashSet::default(),
        };
        for edge in snapshot.edges() {
            let (from, to) = (edge.from(), edge.to());
            if from.node == to.node
                || [from, to].iter().any(|end| {
                    !snapshot
                        .node(end.node)
                        .is_some_and(|node| node_visible(snapshot, node))
                })
            {
                continue;
            }
            for (end, port, peer) in [(0, from, to), (1, to, from)] {
                if let Some(PortSlot::Anchored { side, fraction }) =
                    snapshot.port(port).map(|p| p.slot)
                    && (fraction - 0.5).abs() <= 1e-5
                {
                    fan.ports
                        .entry(port)
                        .or_insert_with(|| FanPort {
                            side,
                            peers: Vec::new(),
                        })
                        .peers
                        .push(Peer {
                            port: peer,
                            edge: edge.id,
                            end,
                            angle: 0.0,
                        });
                }
            }
        }
        fan.ports.retain(|_, port| port.peers.len() > 1);
        for (&port, bucket) in &mut fan.ports {
            for (edge, end, offset) in bucket.layout(snapshot, port, inset, preferred_spacing) {
                fan.offsets.entry(edge).or_default()[end] = offset;
            }
        }
        Some(fan)
    }

    pub(super) fn refresh(&mut self, snapshot: &GraphSnapshot, dirty: &mut FxHashSet<EdgeId>) {
        for id in dirty.iter() {
            if let Some(edge) = snapshot.edge(*id) {
                for port in [edge.from(), edge.to()] {
                    if self.ports.contains_key(&port) {
                        self.pending.insert(port);
                    }
                }
            }
        }
        for port in self.pending.drain() {
            if let Some(bucket) = self.ports.get_mut(&port) {
                for (edge, end, offset) in bucket.layout(snapshot, port, self.inset, self.spacing) {
                    if let Some(offsets) = self.offsets.get_mut(&edge)
                        && std::mem::replace(&mut offsets[end], offset) != offset
                    {
                        dirty.insert(edge);
                    }
                }
            }
        }
    }

    pub(super) fn apply(&self, id: EdgeId, cubic: &mut [GraphPoint; 4]) {
        if let Some(offsets) = self.offsets.get(&id) {
            // Wired ports keep their authored hit targets. Spread the tangent control points
            // so outgoing wires separate on the same side while sharing the port's tip.
            for (point, offset) in cubic[1..3].iter_mut().zip(offsets) {
                let shifted = [point[0] + offset[0], point[1] + offset[1]];
                if crate::model::finite(shifted) {
                    *point = shifted;
                }
            }
        }
    }
}

impl FanPort {
    fn layout(
        &mut self,
        snapshot: &GraphSnapshot,
        port: PortRef,
        inset: f32,
        spacing: f32,
    ) -> impl Iterator<Item = (EdgeId, usize, GraphPoint)> + '_ {
        let side = self.side;
        let node = snapshot.node(port.node);
        let [x, y] = node.map_or([0.0; 2], center);
        for peer in &mut self.peers {
            let [px, py] = snapshot.node(peer.port.node).map_or([x, y], center);
            peer.angle = match side {
                PortSide::Left => (py - y).atan2(x - px),
                PortSide::Right => (py - y).atan2(px - x),
                PortSide::Top => (px - x).atan2(y - py),
                PortSide::Bottom => (px - x).atan2(py - y),
            };
        }
        self.peers
            .sort_unstable_by(|a, b| a.angle.total_cmp(&b.angle).then(a.port.cmp(&b.port)));
        let steps = self
            .peers
            .windows(2)
            .filter(|pair| pair[0].port != pair[1].port)
            .count();
        let vertical = matches!(side, PortSide::Left | PortSide::Right);
        let extent = node.map_or(0.0, |node| {
            let rect = node_rect(node);
            if vertical { rect.height } else { rect.width }
        });
        let step = if steps == 0 {
            0.0
        } else {
            spacing.min(extent * (1.0 - 2.0 * inset) / steps as f32)
        };
        let mut previous = None;
        let mut lane = 0;
        self.peers.iter().map(move |peer| {
            lane += usize::from(previous.is_some_and(|port| port != peer.port));
            previous = Some(peer.port);
            let mut offset = [0.0; 2];
            offset[usize::from(vertical)] = (lane as f32 - steps as f32 * 0.5) * step;
            (peer.edge, peer.end, offset)
        })
    }
}

fn center(node: &GraphNode) -> [f64; 2] {
    let [[left, top], [right, bottom]] = world_bounds(node_rect(node));
    [left.midpoint(right), top.midpoint(bottom)]
}
