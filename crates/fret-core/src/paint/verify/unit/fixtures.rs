use super::*;

const VIEW: [f32; 2] = [960.0, 768.0];

pub(super) fn place(tree: &mut UiTree, node: NodeId, bounds: Rect) {
    tree.node_mut(node).unwrap().set_bounds(bounds).unwrap();
}

pub(super) fn color(tree: &mut UiTree, node: NodeId, color: Color) {
    tree.node_mut(node).unwrap().set_background(color).unwrap();
}

pub(super) fn grid() -> (UiTree, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.flex_direction = FlexDirection::Column;
        }),
    );
    let cell = NodeStyle::default().with(|style| {
        style.width = Length::Px(9.0);
        style.height = Length::Px(7.0);
        style.flex_shrink = 0.0;
        style.background = Color::WHITE;
    });
    let mut last = root;
    for _ in 0..99 {
        let row = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        for _ in 0..100 {
            last = tree.spawn_child(row, NodeKind::Box, cell.clone()).unwrap();
        }
    }
    tree.layout(LayoutPass::new(ViewportMetrics::new(VIEW)));
    tree.clear_dirty();
    (tree, root, last)
}

pub(super) fn icon_branch(tree: &mut UiTree, root: NodeId, icon: Icon) -> (NodeId, NodeId) {
    let branch = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    place(tree, branch, Rect::new(0.0, 0.0, 32.0, 32.0));
    for _ in 0..6 {
        let leaf = tree
            .spawn_child(branch, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(tree, leaf, Rect::new(0.0, 0.0, 32.0, 32.0));
    }
    let icon = tree
        .spawn_child(branch, NodeKind::Icon(icon), NodeStyle::default())
        .unwrap();
    place(tree, icon, Rect::new(0.0, 0.0, 24.0, 24.0));
    (branch, icon)
}
