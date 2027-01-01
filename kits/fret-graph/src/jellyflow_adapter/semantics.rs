use fret_core::{
    NodeEligibility, NodeId, UiTree,
    semantics::{LiveRegion, SemanticsFlags, SemanticsNode, SemanticsRole},
};
use jellyflow::{
    CanvasA11yElement, CanvasA11yFormatter, CanvasEvent, NodeLayoutItem, default_a11y_label,
};

use super::JellyflowFretBridge;
pub(super) struct English;
impl CanvasA11yFormatter for English {
    fn format(&self, element: CanvasA11yElement<'_>) -> String {
        default_a11y_label(element)
    }
}

impl<N: Clone, E: Clone + Default, P: Clone> JellyflowFretBridge<N, E, P> {
    /// Projects a completed plan's item onto its caller-managed retained semantic card.
    /// Call when mounting a card, or when its title or semantic state changes. The host owns
    /// card reuse and removal. The card must be a descendant of the mounted pane.
    pub fn project_card_semantics(
        &self,
        tree: &mut UiTree,
        item: &NodeLayoutItem,
        card: NodeId,
    ) -> bool {
        self.can_label_child(tree, card) && self.label_card(tree, item, card)
    }

    pub(super) fn label_card(
        &self,
        tree: &mut UiTree,
        item: &NodeLayoutItem,
        card: NodeId,
    ) -> bool {
        if !admits_label(tree, card) {
            return false;
        }
        let Some(node) = self.store.graph().nodes.get(&item.id) else {
            return false;
        };
        let label = self.formatter.format(CanvasA11yElement::Node {
            item,
            title: self.title(item.id),
            kind_label: Some(&node.kind),
        });
        if let Some(existing) = tree.authored_semantics(card)
            && existing.label.as_deref() == Some(label.as_str())
            && existing.flags.contains(SemanticsFlags::SELECTED) == item.selected
        {
            return true;
        }
        let mut semantics = tree
            .authored_semantics(card)
            .cloned()
            .unwrap_or_else(|| SemanticsNode::new(SemanticsRole::ListItem));
        semantics.label = Some(label.into());
        semantics.flags.set(SemanticsFlags::SELECTED, item.selected);
        tree.node_mut(card)
            .and_then(|mut card| card.set_semantics(Some(semantics)))
            .is_ok()
    }

    /// Names the host's retained group while the completed frame shows a minimap.
    /// As with cards, the host removes the group when the projection disappears.
    pub fn project_minimap_semantics(&self, tree: &mut UiTree, group: NodeId) -> bool {
        let Some(frame) = self.frame() else {
            return false;
        };
        if frame.minimap_projection.is_none() || !self.can_label_child(tree, group) {
            return false;
        }
        let mut semantics = tree
            .authored_semantics(group)
            .cloned()
            .unwrap_or_else(|| SemanticsNode::new(SemanticsRole::Group));
        semantics.role = SemanticsRole::Group;
        semantics.label = Some(
            self.formatter
                .format(CanvasA11yElement::MiniMap {
                    visible_nodes: frame.foreground_nodes.len() + frame.backdrop_nodes.len(),
                    total_nodes: self.store.graph().nodes.len(),
                    zoom: frame.viewport.zoom,
                })
                .into(),
        );
        tree.node_mut(group)
            .and_then(|mut node| node.set_semantics(Some(semantics)))
            .is_ok()
    }

    fn can_label_child(&self, tree: &UiTree, child: NodeId) -> bool {
        self.is_live(tree)
            && child != self.pane.node()
            && admits_label(tree, child)
            && std::iter::successors(tree.parent(child), |&node| tree.parent(node))
                .any(|node| node == self.pane.node())
    }

    pub(super) fn announce_selection(&self, tree: &mut UiTree, events: &[CanvasEvent]) {
        if !events
            .iter()
            .any(|event| matches!(event, CanvasEvent::SelectionChanged { .. }))
            || !self.is_live(tree)
            || !admits_label(tree, self.pane.node())
            || std::iter::successors(Some(self.pane.node()), |&node| tree.parent(node))
                .any(|node| tree.semantic_flags(node).contains(SemanticsFlags::LIVE_OFF))
        {
            return;
        }
        for event in events {
            if let CanvasEvent::SelectionChanged { selection, .. } = event {
                let title = selection.nodes.first().and_then(|&id| self.title(id));
                tree.announce(
                    self.surface,
                    self.formatter.format(CanvasA11yElement::Selection {
                        selection,
                        focused_title: title,
                    }),
                    LiveRegion::Polite,
                );
            }
        }
    }

    pub(super) fn title(&self, id: jellyflow::NodeId) -> Option<&str> {
        Some(self.node_title?(&self.store.graph().nodes.get(&id)?.data))
    }
}

fn admits_label(tree: &UiTree, node: NodeId) -> bool {
    let flags = tree.semantic_flags(node);
    NodeEligibility::projects_semantics(flags) && !flags.contains(SemanticsFlags::SECRET)
}
