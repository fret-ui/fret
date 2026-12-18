use allocation_counter::measure;
use fret_core::{NodeKind, NodeStyle, TreeError, UiTree};

#[test]
fn wide_key_lookup_and_reordering_allocate_nothing_after_warmup() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let keys: Vec<_> = (0..512).map(|index| format!("key-{index}")).collect();
    let nodes: Vec<_> = keys
        .iter()
        .map(|key| {
            let node = tree
                .spawn_child(root, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.node_mut(node).unwrap().set_key(key.as_str()).unwrap();
            node
        })
        .collect();
    let reverse: Vec<_> = nodes.iter().rev().copied().collect();
    tree.reorder_children(root, &reverse).unwrap();
    let allocations = measure(|| {
        for (key, &node) in keys.iter().zip(&nodes) {
            assert_eq!(tree.find_by_key(root, key), Some(node));
        }
        for _ in 0..8 {
            tree.reorder_children(root, &nodes).unwrap();
            tree.reorder_children(root, &reverse).unwrap();
        }
    });
    assert_eq!(allocations.bytes_total, 0);
    let mut duplicate = nodes.clone();
    duplicate[1] = nodes[0];
    assert!(matches!(
        tree.reorder_children(root, &duplicate),
        Err(TreeError::InvalidChildOrder)
    ));
    tree.node_mut(nodes[1])
        .unwrap()
        .set_key(keys[0].as_str())
        .unwrap();
    assert_eq!(tree.find_by_key(root, &keys[0]), Some(nodes[1]));
    tree.reorder_children(root, &nodes).unwrap();
    assert_eq!(tree.find_by_key(root, &keys[0]), Some(nodes[0]));
    tree.node_mut(nodes[0]).unwrap().clear_key().unwrap();
    assert_eq!(tree.find_by_key(root, &keys[0]), Some(nodes[1]));
    assert!(tree.remove_subtree(nodes[1]));
    assert_eq!(tree.find_by_key(root, &keys[0]), None);
}

#[test]
fn duplicate_keys_keep_local_preorder_after_bucket_removals() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let add = |tree: &mut UiTree, parent| {
        tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())
            .unwrap()
    };
    let key = |tree: &mut UiTree, node| tree.node_mut(node).unwrap().set_key("label").unwrap();
    let mut rows = Vec::new();
    for _ in 0..40 {
        let row = add(&mut tree, root);
        let children: Vec<_> = (0..24).map(|_| add(&mut tree, row)).collect();
        let first = children[18];
        let last = children[23];
        key(&mut tree, last);
        key(&mut tree, first);
        rows.push((row, first, last));
    }
    let allocations = measure(|| {
        for &(row, first, _) in &rows {
            assert_eq!(tree.find_by_key(row, "label"), Some(first));
        }
    });
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));

    for &(row, first, last) in &rows {
        key(&mut tree, row);
        assert_eq!(tree.find_by_key(row, "label"), Some(row));
        tree.node_mut(row).unwrap().clear_key().unwrap();
        assert!(tree.remove_subtree(first));
        assert_eq!(tree.find_by_key(row, "label"), Some(last));
        tree.node_mut(last).unwrap().set_key("renamed").unwrap();
        assert_eq!(tree.find_by_key(row, "label"), None);
        assert_eq!(tree.find_by_key(row, "renamed"), Some(last));
    }
    assert_eq!(tree.find_by_key(root, "label"), None);
    assert_eq!(tree.find_by_key(root, "renamed"), Some(rows[0].2));
}
