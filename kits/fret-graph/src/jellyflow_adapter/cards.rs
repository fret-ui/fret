//! Keyed bindings to host-owned card subtrees in a pane-local overlay.
use super::{JellyflowFretBridge, paint::valid_bounds};
use fret_core::{
    NodeId, OccupantId, PointerFilter, UiTree,
    layout::{Length, Position},
};
use jellyflow::{
    CanvasPoint, CanvasRect, CanvasSize, FramePlan, HandlePosition, MeasuredPort, MountPlan,
    NodeId as GraphNodeId, NodeLayer, NodeLayoutItem, NodeMeasurement, PortId, PortMeasurement,
};
use rustc_hash::FxHashMap;

/// One retained root. Bind socket parts once, after mounting or replacing its subtree.
#[derive(Debug)]
pub struct CardSlot {
    root: OccupantId,
    sockets: Vec<(PortId, OccupantId)>,
    detail: Option<OccupantId>,
    adornment: Option<OccupantId>,
    intrinsic_height: bool,
    visible: bool,
    measuring: bool,
}

impl CardSlot {
    pub fn new(tree: &UiTree, root: NodeId) -> Option<Self> {
        Some(Self {
            root: tree.occupant_id(root)?,
            sockets: Vec::new(),
            detail: None,
            adornment: None,
            intrinsic_height: false,
            visible: false,
            measuring: false,
        })
    }
    pub fn root(&self) -> NodeId {
        self.root.node
    }
    /// Keep authored height for content-sized cards at resting full detail.
    #[must_use]
    pub fn with_intrinsic_height(mut self) -> Self {
        self.intrinsic_height = true;
        self
    }
    fn child(&self, tree: &UiTree, node: NodeId) -> Option<OccupantId> {
        if !self.root.is_live_in(tree)
            || !std::iter::successors(tree.parent(node), |&id| tree.parent(id))
                .any(|id| id == self.root.node)
        {
            return None;
        }
        tree.occupant_id(node)
    }
    pub fn bind_socket(&mut self, tree: &UiTree, port: PortId, node: NodeId) -> bool {
        let Some(child) = self.child(tree, node) else {
            return false;
        };
        if let Some(pair) = self.sockets.iter_mut().find(|p| p.0 == port) {
            pair.1 = child;
        } else {
            self.sockets.push((port, child));
        }
        true
    }
    /// This branch holds inline controls and sockets. Leave the compact shell outside it.
    pub fn bind_detail(&mut self, tree: &UiTree, node: NodeId) -> bool {
        self.detail = self.child(tree, node);
        self.detail.is_some()
    }
    pub fn bind_adornment(&mut self, tree: &UiTree, node: NodeId) -> bool {
        self.adornment = self.child(tree, node);
        self.adornment.is_some()
    }
    fn position(&mut self, tree: &mut UiTree, item: &NodeLayoutItem) {
        if !self.root.is_live_in(tree) {
            return;
        }
        self.visible = true;
        let measure = item.layer == NodeLayer::MeasureOnly;
        let root = self.root.node;
        tree.set_control_hidden(root, false);
        if measure != self.measuring {
            tree.set_aria_hidden(root, measure);
            self.measuring = measure;
        }
        for (part, show) in [
            (self.detail, item.shows_full_detail()),
            (self.adornment, item.accepts_adornments() && !measure),
        ] {
            if let Some(part) = part.filter(|part| part.is_live_in(tree)) {
                tree.set_control_hidden(part.node, !show);
            }
        }
        let _ = tree.node_mut(root).and_then(|mut node| {
            node.edit_style(|style| {
                style.position = Position::Absolute;
                style.inset.left = Some(Length::Px(item.screen_top_left.x));
                style.inset.top = Length::Px(item.screen_top_left.y);
                style.w = None;
                style.width = Length::Px(item.screen_size.width);
                style.h = None;
                style.height = if self.intrinsic_height && item.accepts_canonical_measurement() {
                    Length::Auto
                } else {
                    Length::Px(item.screen_size.height)
                };
                style.pointer_filter = if measure {
                    PointerFilter::IgnoreTree
                } else {
                    PointerFilter::IgnoreSelf
                };
                style.opacity = if measure { 0. } else { 1. };
            })
        });
    }
}

/// The host owns mount lifetime and z order. Replace a binding on keyed remount.
#[derive(Default, Debug)]
pub struct RetainedCards {
    slots: FxHashMap<GraphNodeId, CardSlot>,
    synced: Option<(jellyflow::GraphId, u64)>,
}
impl RetainedCards {
    pub fn insert(&mut self, id: GraphNodeId, card: CardSlot) -> Option<CardSlot> {
        self.synced = None;
        self.slots.insert(id, card)
    }
    pub fn remove(&mut self, id: GraphNodeId) -> Option<CardSlot> {
        self.synced = None;
        self.slots.remove(&id)
    }
    pub fn get(&self, id: GraphNodeId) -> Option<&CardSlot> {
        self.slots.get(&id)
    }
    /// Run after reconciling keyed mounts and before Fret layout. Use a zero-padding
    /// overlay with the same extent and origin as the canvas. Passive chrome passes hits through.
    pub fn sync_cards(&mut self, tree: &mut UiTree, plan: &MountPlan) {
        self.synced = Some((plan.document(), plan.frame_rev()));
        for card in self.slots.values_mut() {
            card.visible = false;
        }
        for item in plan.foreground_nodes.iter().chain(&plan.measure_only_nodes) {
            if let Some(card) = self.slots.get_mut(&item.id) {
                card.position(tree, item);
            }
        }
        for card in self.slots.values() {
            if !card.visible && card.root.is_live_in(tree) {
                tree.set_control_hidden(card.root.node, true);
            }
        }
    }
}

impl<N: Clone, E: Clone + Default, P: Clone> JellyflowFretBridge<N, E, P> {
    /// Label a bound card in a sibling overlay, including Studio's canvas slot.
    pub fn project_slot_semantics(
        &self,
        tree: &mut UiTree,
        item: &NodeLayoutItem,
        cards: &RetainedCards,
    ) -> bool {
        let Some(card) = cards.get(item.id) else {
            return false;
        };
        self.frame().is_some()
            && self.is_live(tree)
            && cards.synced == Some((self.plan.document(), self.plan.frame_rev()))
            && card.visible
            && !card.measuring
            && card.root.is_live_in(tree)
            && tree.interaction_root(card.root.node) == self.surface
            && self.label_card(tree, item, card.root.node)
    }

    /// Phase B. Read untransformed layout boxes and publish geometry and hits together.
    pub fn finish_frame_from_tree(
        &mut self,
        tree: &UiTree,
        cards: &RetainedCards,
    ) -> Option<&FramePlan> {
        if !self.pending
            || !self.is_live(tree)
            || cards.synced != Some((self.plan.document(), self.plan.frame_rev()))
        {
            return None;
        }
        let z = self.plan.viewport.zoom;
        let mut count = 0;
        for item in self
            .plan
            .foreground_nodes
            .iter()
            .chain(&self.plan.measure_only_nodes)
            .filter(|n| n.accepts_canonical_measurement())
        {
            let Some(card) = cards.get(item.id).filter(|c| {
                c.visible
                    && c.root.is_live_in(tree)
                    && tree.interaction_root(c.root.node) == self.surface
            }) else {
                continue;
            };
            let Some(root) = tree.bounds(card.root.node).filter(|&r| valid_bounds(r)) else {
                continue;
            };
            let size = CanvasSize::new(root.width / z, root.height / z);
            // Keep nested socket vectors even when fewer cards qualify on the next frame.
            if count == self.measurements.len() {
                self.measurements.push(NodeMeasurement::new(
                    item.id,
                    size,
                    PortMeasurement::Measured(Vec::new()),
                ));
            }
            let measurement = &mut self.measurements[count];
            measurement.node = item.id;
            measurement.size = size;
            if !matches!(measurement.ports, PortMeasurement::Measured(_)) {
                measurement.ports = PortMeasurement::Measured(Vec::new());
            }
            let PortMeasurement::Measured(ports) = &mut measurement.ports else {
                unreachable!()
            };
            ports.clear();
            for &(id, child) in &card.sockets {
                let Some(port) = self
                    .store
                    .graph()
                    .ports
                    .get(&id)
                    .filter(|p| p.node == item.id)
                else {
                    continue;
                };
                if !child.is_live_in(tree) {
                    continue;
                }
                let Some(r) = tree.bounds(child.node).filter(|&r| valid_bounds(r)) else {
                    continue;
                };
                let side = port.resolved_side();
                // Jellyflow anchors on the outward side midpoint. Use the inward half
                // of the socket so the endpoint coincides with its visual center.
                let mut rect = CanvasRect::new(
                    CanvasPoint::new((r.x - root.x) / z, (r.y - root.y) / z),
                    CanvasSize::new(r.width / z, r.height / z),
                );
                match side {
                    HandlePosition::Left | HandlePosition::Right => {
                        rect.size.width *= 0.5;
                        if side == HandlePosition::Left {
                            rect.origin.x += rect.size.width;
                        }
                    }
                    HandlePosition::Top | HandlePosition::Bottom => {
                        rect.size.height *= 0.5;
                        if side == HandlePosition::Top {
                            rect.origin.y += rect.size.height;
                        }
                    }
                }
                ports.push(MeasuredPort {
                    id,
                    rect_in_node: rect,
                    side,
                });
            }
            count += 1;
        }
        self.finish(count)
    }
}
