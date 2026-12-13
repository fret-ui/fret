use crate::fixtures::IgnoreChanges;
use accesskit_consumer::{NodeRef, Tree};
use fret_a11y::accesskit::{
    Action, ActionData, ActionRequest, NodeId as AccessId, TreeId, TreeUpdate,
};
use fret_a11y::{Accessibility, ActionResult, GraftTarget};
use fret_core::text::TextLayoutCache;
use fret_core::{NodeId, NodeKind, NodeStyle, UiTree};

mod focus;
mod lifecycle;
mod semantics;

const ROOT: AccessId = AccessId(0);

struct Projection {
    bridge: Accessibility,
    text: TextLayoutCache,
    target: GraftTarget,
}

impl Projection {
    fn new(tree_id: TreeId) -> Self {
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        Self {
            bridge,
            text: TextLayoutCache::new(),
            target: GraftTarget {
                tree_id,
                scale: 2.0,
            },
        }
    }

    fn updates(&mut self, tree: &mut UiTree, root: NodeId) -> Vec<TreeUpdate> {
        self.bridge.update(tree, root, &mut self.text, self.target)
    }

    fn update(&mut self, tree: &mut UiTree, root: NodeId) -> TreeUpdate {
        let [update]: [_; 1] = self.updates(tree, root).try_into().unwrap();
        update
    }

    fn id(&self, id: NodeId) -> AccessId {
        self.bridge.published_id(id).unwrap()
    }

    fn published<'a>(&self, consumer: &'a Tree, id: NodeId) -> Option<NodeRef<'a>> {
        consumer
            .state()
            .node_by_tree_local_id(self.bridge.published_id(id)?, self.target.tree_id)
    }

    fn act(
        &self,
        tree: &mut UiTree,
        id: NodeId,
        action: Action,
        data: Option<ActionData>,
    ) -> ActionResult {
        self.bridge.action(
            tree,
            ActionRequest {
                action,
                data,
                target_tree: self.target.tree_id,
                target_node: self.bridge.published_id(id).unwrap_or(AccessId(u64::MAX)),
            },
        )
    }
}

fn box_node(tree: &mut UiTree, parent: Option<NodeId>) -> NodeId {
    let node = tree.spawn(NodeKind::Box, NodeStyle::default());
    if let Some(parent) = parent {
        tree.append_child(parent, node).unwrap();
    }
    node
}

fn replay(consumer: &mut Tree, update: TreeUpdate) {
    let (id, tree_id) = (update.focus, update.tree_id);
    consumer.update_and_process_changes(update, &mut IgnoreChanges);
    let state = consumer.state();
    let mut node = state.node_by_tree_local_id(id, tree_id).unwrap();
    let mut path = std::collections::HashSet::new();
    while let Some(parent) = node.parent() {
        assert!(path.insert(node.id()), "cyclic focus ancestry");
        assert!(parent.child_ids().any(|child| child == node.id()));
        node = parent;
    }
    assert_eq!(node.id(), state.root_id());
}

fn request(consumer: &Tree, id: AccessId, action: Action) -> ActionRequest {
    let node = consumer
        .state()
        .node_by_tree_local_id(id, TreeId::ROOT)
        .unwrap();
    assert!(node.data().supports_action(action));
    let (target_node, target_tree) = node.locate();
    ActionRequest {
        action,
        target_node,
        target_tree,
        data: None,
    }
}
