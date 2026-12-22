use fret_core::{
    NodeEligibility, NodeId, UiTree,
    semantics::{LiveRegion, SemanticsFlags, SemanticsNode, SemanticsRole},
};
use jellyflow::{
    CanvasEvent, NodeLayoutItem, format_node_item_a11y_label, format_selection_announcement_for,
};

use super::JellyflowFretBridge;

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
        if !self.is_live(tree)
            || card == self.pane.node
            || !std::iter::successors(tree.parent(card), |&node| tree.parent(node))
                .any(|node| node == self.pane.node)
            || !admits_label(tree, card)
        {
            return false;
        }
        let Some(node) = self.store.graph().nodes.get(&item.id) else {
            return false;
        };
        let mut semantics = tree
            .authored_semantics(card)
            .cloned()
            .unwrap_or_else(|| SemanticsNode::new(SemanticsRole::ListItem));
        semantics.label =
            Some(format_node_item_a11y_label(item, self.title(item.id), Some(&node.kind)).into());
        semantics.flags.set(SemanticsFlags::SELECTED, item.selected);
        tree.node_mut(card)
            .and_then(|mut card| card.set_semantics(Some(semantics)))
            .is_ok()
    }

    pub(super) fn announce_selection(&self, tree: &mut UiTree, events: &[CanvasEvent]) {
        if !events
            .iter()
            .any(|event| matches!(event, CanvasEvent::SelectionChanged { .. }))
            || !self.is_live(tree)
            || !admits_label(tree, self.pane.node)
            || std::iter::successors(Some(self.pane.node), |&node| tree.parent(node))
                .any(|node| tree.semantic_flags(node).contains(SemanticsFlags::LIVE_OFF))
        {
            return;
        }
        for event in events {
            if let CanvasEvent::SelectionChanged { selection, .. } = event {
                let title = selection.nodes.first().and_then(|&id| self.title(id));
                tree.announce(
                    self.surface,
                    format_selection_announcement_for(selection, title),
                    LiveRegion::Polite,
                );
            }
        }
    }

    fn title(&self, id: jellyflow::NodeId) -> Option<&str> {
        Some(self.node_title?(&self.store.graph().nodes.get(&id)?.data))
    }
}

fn admits_label(tree: &UiTree, node: NodeId) -> bool {
    let flags = tree.semantic_flags(node);
    NodeEligibility::projects_semantics(flags) && !flags.contains(SemanticsFlags::SECRET)
}
