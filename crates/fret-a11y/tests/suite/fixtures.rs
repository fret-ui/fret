use accesskit_consumer::{NodeRef, TreeChangeHandler};
use fret_a11y::accesskit::{
    Action, ActionData, ActionRequest, Node, NodeId as AccessId, TreeId, TreeUpdate,
};
use fret_a11y::{Accessibility, GraftTarget};
use fret_core::{NodeId, NodeKind, NodeStyle, UiTree, text::TextLayoutCache};

pub(super) struct IgnoreChanges;

impl TreeChangeHandler for IgnoreChanges {
    fn node_added(&mut self, _: &NodeRef) {}
    fn node_removed(&mut self, _: &NodeRef) {}
    fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
}

pub(super) fn access_id(bridge: &Accessibility, id: NodeId) -> AccessId {
    bridge.published_id(id).unwrap()
}

pub(super) fn node(update: &TreeUpdate, id: AccessId) -> &Node {
    &update.nodes.iter().find(|(key, _)| *key == id).unwrap().1
}

pub(super) fn contains(bridge: &Accessibility, update: &TreeUpdate, id: NodeId) -> bool {
    bridge
        .published_id(id)
        .is_some_and(|id| update.nodes.iter().any(|(key, _)| *key == id))
}

pub(super) fn spawn_box(tree: &mut UiTree) -> NodeId {
    tree.spawn(NodeKind::Box, NodeStyle::default())
}

pub(super) fn spawn_input(tree: &mut UiTree, parent: NodeId, value: &str) -> NodeId {
    let input = tree.spawn(
        NodeKind::Text(value.into()),
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    tree.append_child(parent, input).unwrap();
    tree.set_text_input(input, Some(Default::default()));
    input
}

pub(super) fn update(
    bridge: &mut Accessibility,
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
) -> TreeUpdate {
    let updates = bridge.update(
        tree,
        root,
        text,
        GraftTarget {
            tree_id: TreeId::ROOT,
            scale: 1.0,
        },
    );
    let [update]: [TreeUpdate; 1] = updates.try_into().unwrap();
    update
}

pub(super) fn request(
    bridge: &Accessibility,
    id: NodeId,
    action: Action,
    data: Option<ActionData>,
) -> ActionRequest {
    ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: bridge.published_id(id).unwrap_or(AccessId(u64::MAX)),
        data,
    }
}

pub(super) fn window_id(update: &TreeUpdate) -> AccessId {
    update.tree.as_ref().unwrap().root
}
