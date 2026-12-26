use super::MountedBlueprint;
use fret_core::{NodeId, UiTree};

impl MountedBlueprint {
    /// Canonical nominal controller endpoint on a live mounted node.
    pub fn wire_attachment(&self, node: NodeId) -> Option<fret_loader::WireAttachment> {
        self.is_live_node(node).then_some(())?;
        self.mounted_bundle()?.wire_attachment(node)
    }
    /// Live owner for a nominal endpoint.
    pub fn wire_owner(&self, node: NodeId) -> Option<NodeId> {
        self.is_live_node(node).then_some(())?;
        self.mounted_bundle()?.wire_owner(node)
    }
    /// Behavioral role after structural binding and controller-local fallback.
    pub fn controller_part(&self, node: NodeId) -> Option<&str> {
        self.mounted_bundle()?.live_part(node)
    }

    /// Checks membership through the live authored subtree, stopping at attachment boundaries.
    pub fn owns_live_node(&self, tree: &UiTree, node: NodeId) -> bool {
        if self.tree_id() != tree.id() || tree.kind(node).is_none() {
            return false;
        }
        let mut current = node;
        while current != self.root() {
            if !self.is_live_node(current) {
                return false;
            }
            let Some(parent) = tree.parent(current) else {
                return false;
            };
            if self.tag(parent) == Some("host_slot") {
                return false;
            }
            current = parent;
        }
        true
    }

    /// Traverses only this mount's live authored parts and bindings.
    pub fn owned_subtree<'a>(
        &'a self,
        tree: &'a UiTree,
        root: NodeId,
    ) -> impl Iterator<Item = NodeId> + 'a {
        let mut pending = smallvec::SmallVec::<[NodeId; 8]>::new();
        if self.owns_live_node(tree, root) {
            pending.push(root);
        }
        std::iter::from_fn(move || {
            let node = pending.pop()?;
            if self.tag(node) != Some("host_slot") {
                pending.extend(
                    tree.children(node)
                        .iter()
                        .rev()
                        .copied()
                        .filter(|&child| self.is_live_node(child)),
                );
            }
            Some(node)
        })
    }
}
